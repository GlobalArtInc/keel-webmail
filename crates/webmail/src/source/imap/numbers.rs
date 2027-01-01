use std::collections::BTreeSet;

pub(super) fn set(numbers: impl IntoIterator<Item = u32>) -> String {
    let numbers: BTreeSet<u32> = numbers.into_iter().collect();
    let mut runs = Vec::<(u32, u32)>::new();
    for number in numbers {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == number => *last = number,
            _ => runs.push((number, number)),
        }
    }
    let runs = runs.into_iter().map(|(first, last)| match first == last {
        true => first.to_string(),
        false => format!("{first}:{last}"),
    });
    runs.collect::<Vec<_>>().join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_names_the_numbers_it_was_given_and_no_others() {
        for (numbers, text) in [
            (vec![7], "7"),
            (vec![3, 1, 2, 2], "1:3"),
            (vec![9, 5, 1, 6], "1,5:6,9"),
            (vec![u32::MAX, u32::MAX - 1, 1], "1,4294967294:4294967295"),
            (vec![], ""),
        ] {
            assert_eq!(set(numbers), text);
        }
    }
}
