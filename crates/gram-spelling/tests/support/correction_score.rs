use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\W_]+(?:['’][^\W_]+)*|\S").unwrap());

#[derive(Default)]
pub struct Score {
    pub fixed: usize,
    pub missed: usize,
    pub wrong: usize,
}

impl Score {
    pub fn record(&mut self, input: &str, reference: &str, output: &str) {
        let input = tokens(input);
        let expected = edits(&input, &tokens(reference));
        let actual = edits(&input, &tokens(output));
        self.fixed += expected.intersection(&actual).count();
        self.missed += expected.difference(&actual).count();
        self.wrong += actual.difference(&expected).count();
    }
}

fn tokens(text: &str) -> Vec<&str> {
    TOKEN.find_iter(text).map(|token| token.as_str()).collect()
}

type Edit<'a> = (usize, usize, Vec<&'a str>);

fn edits<'a>(input: &[&str], output: &[&'a str]) -> HashSet<Edit<'a>> {
    let mut matched = Vec::new();
    matching_runs(input, output, 0, 0, &mut matched);
    matched.push((input.len(), output.len(), 0));

    let mut edits = HashSet::new();
    let (mut a, mut b) = (0, 0);
    for (next_a, next_b, length) in matched {
        if next_a > a && next_a - a == next_b - b {
            // Adjacent one-for-one substitutions each count as a seeded error.
            for (offset, word) in output[b..next_b].iter().enumerate() {
                edits.insert((a + offset, a + offset + 1, vec![*word]));
            }
        } else if next_a != a || next_b != b {
            edits.insert((a, next_a, output[b..next_b].to_vec()));
        }
        (a, b) = (next_a + length, next_b + length);
    }
    edits
}

// Match longest contiguous runs, with ties going to the earliest input and
// then output position. This preserves the original corpus scorer's alignment.
fn matching_runs(
    input: &[&str],
    output: &[&str],
    left: usize,
    right: usize,
    matches: &mut Vec<(usize, usize, usize)>,
) {
    let mut lengths = vec![0; output.len() + 1];
    let (mut a, mut b, mut size) = (0, 0, 0);
    for (i, source) in input.iter().enumerate() {
        let mut previous = 0;
        for (j, target) in output.iter().enumerate() {
            let length = usize::from(source == target) * (previous + 1);
            previous = std::mem::replace(&mut lengths[j + 1], length);
            if length > size {
                size = length;
                (a, b) = (i + 1 - size, j + 1 - size);
            }
        }
    }
    if size != 0 {
        matching_runs(&input[..a], &output[..b], left, right, matches);
        matches.push((left + a, right + b, size));
        matching_runs(
            &input[a + size..],
            &output[b + size..],
            left + a + size,
            right + b + size,
            matches,
        );
    }
}
