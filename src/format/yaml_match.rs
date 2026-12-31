//! Which elements of a list can stay where they are.

/// Whether each element can stay where it is: the most of them whose `origins`
/// are in order. One with no origin cannot.
pub(super) fn longest_run(origins: &[Option<usize>]) -> Vec<bool> {
    // `ends[n]` is the element that ends the run of n + 1 with the smallest
    // origin, and `before` the one each element follows in its longest run.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; origins.len()];
    for (at, origin) in origins.iter().enumerate() {
        if origin.is_none() {
            continue;
        }
        let length = ends.partition_point(|&end| origins[end] < *origin);
        before[at] = length.checked_sub(1).map(|shorter| ends[shorter]);
        if length == ends.len() {
            ends.push(at);
        } else {
            ends[length] = at;
        }
    }
    let mut stays = vec![false; origins.len()];
    let mut next = ends.last().copied();
    while let Some(at) = next {
        stays[at] = true;
        next = before[at];
    }
    stays
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::within_a_minute;

    #[test]
    fn the_longest_run_in_order_stays() {
        for (origins, stays) in [
            (vec![Some(0), Some(1), None, Some(2)], "1101"),
            (vec![Some(2), Some(0), Some(1)], "011"),
            (vec![Some(1), Some(2), Some(0), Some(3)], "1101"),
            (vec![Some(3), Some(4), Some(0), Some(1), Some(2)], "00111"),
            (vec![None], "0"),
            (vec![], ""),
        ] {
            let expected: Vec<bool> = stays.chars().map(|c| c == '1').collect();
            assert_eq!(longest_run(&origins), expected, "{origins:?}");
        }
    }

    #[test]
    fn the_longest_run_of_a_long_list_scales() {
        const ELEMENTS: usize = 100_000;
        let stays = within_a_minute(|| {
            let origins: Vec<_> = (0..ELEMENTS).rev().map(Some).collect();
            longest_run(&origins)
        });
        assert_eq!(stays.iter().filter(|&&stays| stays).count(), 1);
    }
}
