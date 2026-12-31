use crate::reconcile::collapse::{reconcile_and_judge, NormalizedInput, Rewrites};
use crate::reconcile::{MergeKeys, Options, Pairing};
use crate::value::{Leaf, Node};

/// What a run given each of `merge_keys` as a `--merge-key` merges `target` and
/// `desired` to, and which records it paired. `sep` is the format's key-path separator.
pub(crate) fn merged<L: Leaf>(
    target: &Node<L>,
    desired: &Node<L>,
    base: Option<&Node<L>>,
    merge_keys: &[&str],
    sep: &str,
) -> (Node<L>, Pairing) {
    let merge_keys: Vec<String> = merge_keys.iter().map(|key| (*key).to_owned()).collect();
    let options = Options {
        merge_keys: MergeKeys::parse(&merge_keys, sep).unwrap(),
        ..Options::default()
    };
    let rewritten = Rewrites::new();
    let [target, desired] = [target, desired].map(|seen| NormalizedInput {
        seen,
        original: None,
        rewritten: &rewritten,
    });
    let (result, _, pairing) = reconcile_and_judge(target, desired, base, &options);
    (result, pairing)
}

/// Run `work` on its own thread and return what it returns, exiting the test
/// binary once it has taken a minute rather than waiting out a quadratic step:
/// a thread cannot be stopped, and left running it would take a core (and
/// whatever memory it goes on to allocate) from every test that runs after.
/// A panic in `work` is passed on.
pub(crate) fn within_a_minute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || sender.send(work()));
    match receiver.recv_timeout(std::time::Duration::from_secs(60)) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            use std::io::Write as _;
            // Not `eprintln!`: libtest captures that, and the exit discards it.
            let _ = writeln!(
                std::io::stderr(),
                "{}: still running after a minute; exiting",
                std::thread::current().name().unwrap_or("a scaling test"),
            );
            std::process::exit(101)
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => match worker.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(_) => unreachable!("the worker sends before it returns"),
        },
    }
}
