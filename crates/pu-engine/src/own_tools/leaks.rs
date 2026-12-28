//! Saved values at random places of random answers: no piece of one may come
//! out, wherever it stands and wherever the answer is cut.

use pu_core::protocol::Secret;
use pu_core::protocol::own_tools::Secrets;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;

use super::clean;
use super::program::{End, Printed, said};
use super::server::{GoesOn, LastWords};
use super::store::Blank;

/// Numbers that look random, and are the same for the same seed.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() % end as u64).unwrap()
    }

    fn one<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())].clone()
    }

    fn letters(&mut self, long: usize) -> String {
        let letter = |_| char::from(b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOP"[self.below(42)]);
        (0..long).map(letter).collect()
    }

    /// What a tool prints around them, in letters that none of them has.
    fn noise(&mut self, most: usize) -> String {
        let long = self.below(most + 1);
        let parts = [
            "0",
            "17",
            " ",
            "9 9",
            "\u{e9}",
            "\u{1b}[1m",
            "\t",
            "\\",
            "\"",
            "{",
            "=",
        ];
        let mut noise = String::new();
        while noise.len() < long {
            noise.push_str(self.one(&parts));
        }
        noise
    }

    /// A few saved values, that can be part of or run into one another.
    fn secrets(&mut self) -> Secrets {
        let mut all = Vec::new();
        for _ in 0..=self.below(3) {
            let long = 8 + self.below(40);
            let one = self.letters(long);
            all.push(match self.below(8) {
                0 => format!("{one}\u{e9}{}", self.letters(9)),
                1 => format!("{one} \"{}\\{}", self.letters(9), self.letters(9)),
                2 => format!("{one}[saved value of A, not shown]{}", self.letters(9)),
                3 => format!("Bearer {one}"),
                4 => self.letters(1200),
                5 => self.letters(1).repeat(long),
                _ => one,
            });
        }
        if self.below(3) == 0 {
            // One that goes on after another, or begins in it.
            let first = all[0].clone();
            let half: String = first.chars().skip(first.chars().count() / 2).collect();
            all.push(format!("{}{}", self.one(&[first, half]), self.letters(9)));
        }
        let names = ["A", "B", "C", "D", "E"].map(String::from);
        names
            .into_iter()
            .zip(all.iter().map(|it| Secret::new(&**it)))
            .collect()
    }

    /// Text with some of them in it, as a tool may write them.
    fn text(&mut self, secrets: &Secrets, most: usize) -> String {
        let all: Vec<_> = secrets.values().map(|it| it.expose().to_owned()).collect();
        let mut text = self.noise(most);
        for _ in 0..=self.below(4) {
            let one = self.one(&all);
            text.push_str(&match self.below(6) {
                0 => Value::from(one).to_string(),
                1 => {
                    let at = self.below(one.chars().count());
                    let at = one.char_indices().nth(at).unwrap().0;
                    let code = self.one(&["\u{1b}[31m", "\u{202e}", "\u{0}"]);
                    format!("{}{code}{}", &one[..at], &one[at..])
                }
                // One that takes a letter of it with it.
                2 => format!("\u{1b}[{one}"),
                _ => one,
            });
            let most = self.one(&[0, 1, 30]);
            text.push_str(&self.noise(most));
        }
        text
    }

    /// Any JSON with some of them anywhere.
    fn json(&mut self, secrets: &Secrets, deep: usize) -> Value {
        match self.below(if deep == 0 { 1 } else { 4 }) {
            0 => self.text(secrets, 20).into(),
            1 => (0..self.below(3))
                .map(|_| self.json(secrets, deep - 1))
                .collect(),
            _ => {
                let mut fields = serde_json::Map::new();
                if self.below(3) == 0 {
                    fields.insert("type".into(), self.one(&["image", "audio", "text"]).into());
                }
                for _ in 0..=self.below(3) {
                    let own = self.text(secrets, 9);
                    let name = self
                        .one(&["blob", "data", "text", "content", &own])
                        .to_owned();
                    fields.insert(name, self.json(secrets, deep - 1));
                }
                fields.into()
            }
        }
    }
}

/// A piece of one of `secrets` in `told`, of eight letters.
fn piece(secrets: &Secrets, told: &str) -> Option<String> {
    // What stands there for one, which one can contain.
    let mut told = told.to_owned();
    for name in secrets.keys() {
        // A code before it can take its bracket.
        let says = format!("saved value of {name}, not shown]");
        told = told.replace(&format!("[{says}"), "\n").replace(&says, "\n");
    }
    let is_ours = |it: &str| "[saved value of A, not shown]Bearer ".contains(it);
    secrets.values().find_map(|it| {
        let all: Vec<char> = it.expose().chars().collect();
        let mut pieces = all.windows(8).map(|it| it.iter().collect::<String>());
        pieces.find(|it| !is_ours(it) && told.contains(it.as_str()))
    })
}

/// Every text and name in `value`, as one who reads it sees them.
fn read(value: &Value, into: &mut String) {
    match value {
        Value::String(said) => *into = format!("{into}\n{said}\n{}", clean::text(said, usize::MAX)),
        Value::Array(all) => all.iter().for_each(|it| read(it, into)),
        Value::Object(all) => all.iter().for_each(|(name, it)| {
            *into = format!("{into}\n{}\n", clean::text(name, usize::MAX));
            read(it, into);
        }),
        _ => {}
    }
}

#[tokio::test]
async fn given_saved_values_anywhere_should_let_no_piece_of_one_out() {
    const ROUNDS: u64 = 10_000;
    let first = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let first = u64::try_from(first % 1_000_000_007).unwrap();
    for round in 0..ROUNDS {
        // To run one again, put its number here.
        let seed = first + round;
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let secrets = dice.secrets();
        let blank = Blank::of(&secrets);
        let none = Printed::default();
        let told = match dice.below(4) {
            // What a server answers, as it goes to an agent.
            0 | 1 => {
                let data = dice.text(&secrets, 20);
                let most = match dice.below(800) {
                    0 => clean::LONGEST_TEXT + 40,
                    _ => 20,
                };
                let mut said = json!({
                    "content": [
                        {"type": "text", "text": dice.text(&secrets, most)},
                        {"type": "image", "mimeType": "image/png", "data": data},
                        {"type": "resource", "resource": {"uri": "x://y", "blob": data}},
                    ],
                    "structuredContent": dice.json(&secrets, 3),
                    "_meta": dice.json(&secrets, 2),
                });
                blank.value(&mut said);
                let mut said = clean::result(said);
                blank.value(&mut said);
                said
            }
            // What a program printed, stopped anywhere.
            2 => {
                let bytes = dice.text(&secrets, 40).into_bytes();
                let end = dice.below(bytes.len() + 1);
                let more = bytes.len() - end;
                let bytes = bytes[..end].to_vec();
                let (more, is_read, end) = match dice.below(3) {
                    0 => (more, true, End::Code(0)),
                    // Something it left running held its output open.
                    1 => (0, false, End::Code(0)),
                    _ => (0, true, End::Signal),
                };
                let is_whole = more == 0 && is_read && matches!(end, End::Code(_));
                let printed = Printed { bytes, more };
                match is_whole {
                    true => said(&printed, &none, end, is_read, &blank),
                    false => said(&none, &printed, end, is_read, &blank),
                }
            }
            // The last that a server printed as errors, of about as much as is
            // kept of it.
            _ => {
                let mut printed = dice.text(&secrets, 40);
                let after = dice.text(&secrets, 20);
                let room = (4096 + dice.below(40)).saturating_sub(printed.len() + after.len());
                let between = dice.one(&["0", " ", "\n", "7 "]);
                printed.push_str(&between.repeat(room / between.len()));
                printed.push_str(&after);
                printed.push_str(dice.one(&["", "\n"]));
                let last = LastWords::default();
                let printed = printed.as_bytes();
                // All of it, or as far as it had come.
                if dice.below(2) == 0 {
                    last.clone().listen(printed).await;
                } else {
                    let so_far = &printed[..dice.below(printed.len() + 1)];
                    last.clone().listen(so_far.chain(GoesOn)).await;
                }
                last.text(&blank).into()
            }
        };
        let mut all = String::new();
        read(&told, &mut all);
        let piece = piece(&secrets, &all);
        assert_eq!(
            piece,
            None,
            "seed {seed}: {}",
            &all[..all.ceil_char_boundary(2000)]
        );
    }
}
