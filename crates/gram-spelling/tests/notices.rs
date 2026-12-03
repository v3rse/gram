//! The frequency list is third-party data. Its licences require the full
//! notices to travel with source and binary builds, so the root `NOTICE`
//! (which the shipped third-party licence file includes) and
//! `data/THIRD-PARTY.md` must both carry them.

const NOTICE: &str = include_str!("../../../NOTICE");
const THIRD_PARTY: &str = include_str!("../data/THIRD-PARTY.md");

#[test]
fn both_files_carry_the_full_notices_of_the_frequency_list() {
    for (name, text) in [("NOTICE", NOTICE), ("THIRD-PARTY.md", THIRD_PARTY)] {
        for required in [
            // SymSpell, MIT.
            "Copyright (c) 2018 Wolf Garbe",
            "The above copyright notice and this permission notice shall be included in all",
            "THE SOFTWARE IS PROVIDED \"AS IS\"",
            // Google Books Ngram data.
            "Creative Commons Attribution 3.0 Unported",
            "https://creativecommons.org/licenses/by/3.0/",
            "https://storage.googleapis.com/books/ngrams/books/datasetsv3.html",
            // SCOWL and the lists it includes.
            "Copyright 2000-2018 by Kevin Atkinson",
            "Copyright 1997 by Princeton University",
            "Copyright (c) J Ross Beresford 1993-1999",
            "Copyright 1993, Geoff Kuenning",
            "Copyright 2016 by Benjamin Titze",
        ] {
            assert!(
                text.contains(required),
                "{name} is missing the notice line: {required}"
            );
        }
    }
}
