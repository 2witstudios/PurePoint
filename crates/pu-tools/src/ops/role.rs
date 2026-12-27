//! What the command line and the tools both do to show a role before it is
//! approved.

/// `text` with what a terminal would act on, or nobody would see, written out:
/// a role's file must not look like another one to who approves it.
pub fn plain(text: &str) -> String {
    let acts = |c: &char| {
        *c != '\t'
            && (pu_core::roles::hidden(*c)
                // They shape the character before, and are unseen themselves.
                || matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}'))
    };
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match acts(&c) {
            true => plain.extend(c.escape_unicode()),
            false => plain.push(c),
        }
    }
    plain
}

/// The lines that are only in `before` (`-`) and only in `now` (`+`).
pub fn changes(before: &str, now: &str) -> Vec<String> {
    let (before, now): (Vec<_>, Vec<_>) = (before.lines().collect(), now.lines().collect());
    let same = |(a, b): &(&&str, &&str)| a == b;
    let first = before.iter().zip(&now).take_while(same).count();
    let (before, now) = (&before[first..], &now[first..]);
    let last = before.iter().rev().zip(now.iter().rev());
    let last = last.take_while(same).count();
    let (before, now) = (&before[..before.len() - last], &now[..now.len() - last]);
    // How many lines both still have in common from each place on. Two files
    // too long for that count as having none.
    let width = now.len() + 1;
    let small = before.len().saturating_mul(width) <= 4_000_000;
    let mut common = vec![0_u32; if small { (before.len() + 1) * width } else { 0 }];
    if small {
        for b in (0..before.len()).rev() {
            for n in (0..now.len()).rev() {
                common[b * width + n] = if before[b] == now[n] {
                    common[(b + 1) * width + n + 1] + 1
                } else {
                    common[(b + 1) * width + n].max(common[b * width + n + 1])
                };
            }
        }
    }
    let (mut b, mut n) = (0, 0);
    let mut changes = Vec::new();
    while b < before.len() || n < now.len() {
        let both = small && b < before.len() && n < now.len();
        if both && before[b] == now[n] {
            (b, n) = (b + 1, n + 1);
        } else if n == now.len()
            || (b < before.len()
                && (!both || common[(b + 1) * width + n] >= common[b * width + n + 1]))
        {
            changes.push(format!("- {}", before[b]));
            b += 1;
        } else {
            changes.push(format!("+ {}", now[n]));
            n += 1;
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_changed_role_should_show_what_changed() {
        let before = "a: 1\nb: 2\nc: 3\n";
        assert_eq!(
            changes(before, "a: 1\nb: 9\nd: 4\nc: 3\n"),
            ["- b: 2", "+ b: 9", "+ d: 4"]
        );
        assert_eq!(changes(before, "a: 1\nb: 2\nb: 2\nc: 3\n"), ["+ b: 2"]);
        assert_eq!(changes("", "a: 1"), ["+ a: 1"]);
        assert_eq!(
            changes(
                "p: 1\nc:\n- test\n- status\n",
                "p: 2\nc:\n- test\n- push\n- status\n"
            ),
            ["- p: 1", "+ p: 2", "+ - push"]
        );
        let long = |word: &str| format!("{word}\n").repeat(3000);
        let all = changes(&long("a"), &long("b"));
        assert_eq!((all.len(), &*all[0], &*all[5999]), (6000, "- a", "+ b"));
    }

    #[test]
    fn given_a_role_that_would_steer_the_terminal_should_show_it_written_out() {
        assert_eq!(
            plain("a\tb é\u{1b}[2K\r\u{202e}"),
            "a\tb é\\u{1b}[2K\\u{d}\\u{202e}"
        );
        // A model reads these though nobody sees them.
        assert_eq!(
            plain("\u{e0041}\u{ad}\u{200d}\u{fe01}"),
            "\\u{e0041}\\u{ad}\\u{200d}\\u{fe01}"
        );
    }
}
