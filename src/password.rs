//! Random strong passwords for the note editor's "generate password" button.

use rand::rngs::OsRng;
use rand::Rng;

pub const PASSWORD_LENGTH: usize = 12;

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";
const SYMBOLS: &str = "!@#$%^&*-_=+?";
const CHAR_CLASSES: [&str; 4] = [LOWER, UPPER, DIGITS, SYMBOLS];

fn has_every_char_class(password: &str) -> bool {
    CHAR_CLASSES
        .iter()
        .all(|class| password.chars().any(|c| class.contains(c)))
}

/// A random 12-character password with at least one lower case letter, upper case letter,
/// digit and symbol, drawn from the operating system's secure random generator.
pub fn generate() -> String {
    let all: Vec<char> = CHAR_CLASSES.concat().chars().collect();
    loop {
        let password: String = (0..PASSWORD_LENGTH)
            .map(|_| all[OsRng.gen_range(0..all.len())])
            .collect();
        // Start over rather than patch a character in, so every valid password is equally likely.
        if has_every_char_class(&password) {
            return password;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_strong_and_differ() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..2000 {
            let p = generate();
            assert_eq!(p.chars().count(), PASSWORD_LENGTH);
            assert!(has_every_char_class(&p), "{p}");
            assert!(p.chars().all(|c| CHAR_CLASSES.iter().any(|class| class.contains(c))));
            assert!(seen.insert(p), "the same password came out twice");
        }
    }
}
