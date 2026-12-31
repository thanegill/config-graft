//! The `--decode` and `--encode` programs a byte-format run passes TARGET through,
//! for an app that wraps its document in something the format's parser can't read
//! (compression, a banner, a version header).
//!
//! Each runs directly, never through a shell, with no arguments, with config-graft's
//! environment and working directory plus the `CONFIG_GRAFT_*` variables
//! [`HookEnv`] describes, and with no timeout. Its stdout is the result; its stderr
//! is kept, passed on to config-graft's own when it succeeds and quoted in the
//! refusal when it fails.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};

use crate::format::{is_blank, FormatKind, ParseFailure};
use crate::write::TEMP_PREFIX;

/// Which of the two programs a refusal is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hook {
    Decode,
    Encode,
}

impl Hook {
    /// The flag that names this program.
    pub(crate) fn flag(self) -> &'static str {
        match self {
            Hook::Decode => "--decode",
            Hook::Encode => "--encode",
        }
    }

    /// The program's `CONFIG_GRAFT_HOOK`.
    fn name(self) -> &'static str {
        match self {
            Hook::Decode => "decode",
            Hook::Encode => "encode",
        }
    }
}

/// A byte-format run's `--decode` and `--encode` programs. A decode always comes
/// with an encode, which the command line requires.
pub(crate) struct Hooks {
    pub(crate) decode: Option<PathBuf>,
    pub(crate) encode: Option<PathBuf>,
    /// Whether decode must turn what encode printed back into the reconciled
    /// document before it is used: true without `--no-encode-check`.
    pub(crate) check_encode: bool,
}

/// What both programs are told about the run, as environment variables.
pub(crate) struct HookEnv<'a> {
    /// `CONFIG_GRAFT_FORMAT`: the subcommand.
    pub(crate) format: &'static str,
    /// `CONFIG_GRAFT_TARGET`: TARGET as given.
    pub(crate) target: &'a Path,
    /// `CONFIG_GRAFT_TARGET_RESOLVED`: the file the write lands on, which is
    /// `target` unless `--follow-symlinks` follows it through a link.
    pub(crate) target_resolved: &'a Path,
    /// TARGET's bytes as the pass read them (`None`: no file), or for the decode that
    /// checks an encode, the bytes that encode made, copied to a private file named by
    /// `CONFIG_GRAFT_ORIGINAL`. `CONFIG_GRAFT_FIRST_APPLY` is `1` when they are missing
    /// or only whitespace, which the run reconciles as a first apply, and `0`
    /// otherwise.
    pub(crate) original: Option<&'a [u8]>,
}

/// Why a program's output was not used.
#[derive(Debug)]
pub enum HookFailure {
    /// It could not be started, fed or read, or its copy of TARGET could not be made.
    Io(std::io::Error),
    /// It exited non-zero, or a signal ended it.
    Failed { status: ExitStatus, stderr: Vec<u8> },
    /// It succeeded but printed nothing, or only whitespace, for input that holds
    /// something: a decode that does so would make a first apply of a file full of
    /// app-owned keys, and an encode that does so would empty the file.
    PrintedNothing { status: ExitStatus, stderr: Vec<u8> },
}

/// Why what `--encode` printed is not used although the program succeeded: how
/// `--decode` failed to turn it back into the reconciled document.
#[derive(Debug)]
pub enum EncodeMismatch {
    /// The decode itself failed or printed nothing.
    Decode(HookFailure),
    /// What it printed does not parse as the run's format.
    Unreadable {
        kind: FormatKind,
        failure: ParseFailure,
    },
    /// What it printed holds other values.
    OtherDocument,
}

/// The document from `--decode`'s `program`, which gets `env`'s original, TARGET's
/// bytes or those `--encode` made to replace them, on its stdin. They must hold
/// something.
pub(crate) fn decode(program: &Path, env: &HookEnv<'_>) -> Result<Vec<u8>, HookFailure> {
    let output = run(program, Hook::Decode, env, env.original.unwrap_or_default())?;
    succeeded(output, true)
}

/// The bytes to write, from `--encode`'s `program`, which gets `document`, the
/// reconciled document, on its stdin.
pub(crate) fn encode(
    program: &Path,
    document: &[u8],
    env: &HookEnv<'_>,
) -> Result<Vec<u8>, HookFailure> {
    let output = run(program, Hook::Encode, env, document)?;
    succeeded(output, !is_blank(document))
}

/// `output`'s stdout, unless the program failed, or printed nothing when `required`.
/// The stderr of one that succeeded is passed on to config-graft's own.
fn succeeded(output: Output, required: bool) -> Result<Vec<u8>, HookFailure> {
    let Output {
        status,
        stdout,
        stderr,
    } = output;
    if !status.success() {
        return Err(HookFailure::Failed { status, stderr });
    }
    if required && is_blank(&stdout) {
        return Err(HookFailure::PrintedNothing { status, stderr });
    }
    let _ = std::io::stderr().write_all(&stderr);
    Ok(stdout)
}

/// Run `program` as `hook`, with `env`'s variables, `input` on its stdin, and its
/// stdout and stderr captured. The input is written from a thread of its own, so a
/// program that prints before it has read everything cannot block on a full pipe.
/// One that exits without reading all of it is judged by its status, as a shell
/// pipeline would judge it.
fn run(program: &Path, hook: Hook, env: &HookEnv<'_>, input: &[u8]) -> Result<Output, HookFailure> {
    let mut original = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile()
        .map_err(HookFailure::Io)?;
    original
        .write_all(env.original.unwrap_or_default())
        .and_then(|()| original.flush())
        .map_err(HookFailure::Io)?;
    let first_apply = if env.original.is_none_or(is_blank) {
        "1"
    } else {
        "0"
    };
    let mut child = Command::new(program)
        .env("CONFIG_GRAFT_HOOK", hook.name())
        .env("CONFIG_GRAFT_FORMAT", env.format)
        .env("CONFIG_GRAFT_TARGET", env.target)
        .env("CONFIG_GRAFT_TARGET_RESOLVED", env.target_resolved)
        .env("CONFIG_GRAFT_FIRST_APPLY", first_apply)
        .env("CONFIG_GRAFT_ORIGINAL", original.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(HookFailure::Io)?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    std::thread::scope(|scope| {
        let feeding = scope.spawn(move || match stdin.write_all(input) {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            fed => fed,
        });
        let output = child.wait_with_output();
        let fed = feeding
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        fed.and(output).map_err(HookFailure::Io)
    })
}
