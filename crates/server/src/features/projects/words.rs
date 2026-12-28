use std::fmt::Write;

const ADJECTIVES: [&str; 40] = [
    "Amber", "Arctic", "Bold", "Bright", "Calm", "Cedar", "Clear", "Coastal", "Copper", "Crisp",
    "Dawn", "Deep", "Delta", "Early", "Emerald", "Fine", "First", "Fresh", "Golden", "Grand",
    "Harbor", "High", "Keen", "Light", "Linen", "Maple", "Misty", "Modern", "Noble", "North",
    "Olive", "Open", "Quiet", "Rapid", "Sharp", "Silver", "Steady", "Stone", "Warm", "Wide",
];

const NOUNS: [&str; 40] = [
    "Anchor", "Atlas", "Basin", "Beacon", "Bridge", "Brook", "Canyon", "Chart", "Compass", "Cove",
    "Crest", "Field", "Forest", "Forge", "Garden", "Glade", "Grove", "Harbor", "Haven", "Horizon",
    "Index", "Island", "Ledger", "Meadow", "Mesa", "Metric", "Orchard", "Outpost", "Peak", "Pier",
    "Plain", "Plateau", "Plaza", "Point", "Quarry", "Ridge", "River", "Signal", "Summit", "Valley",
];

fn random_index(len: usize) -> usize {
    debug_assert!(len > 0 && len <= 256);
    // Reject values at or above the largest multiple of `len` in 0..256 so every index is uniform.
    let limit = (256 / len) * len;
    let mut byte = [0u8; 1];
    loop {
        getrandom::fill(&mut byte).expect("the operating system gives random bytes");
        let value = usize::from(byte[0]);
        if value < limit {
            return value % len;
        }
    }
}

pub fn random_name() -> String {
    let adj = ADJECTIVES[random_index(ADJECTIVES.len())];
    let noun = NOUNS[random_index(NOUNS.len())];
    format!("{adj} {noun}")
}

pub fn random_gradient_seed() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system gives random bytes");
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::{ADJECTIVES, NOUNS, random_gradient_seed, random_name};

    #[test]
    fn random_name_uses_title_case_word_lists() {
        for _ in 0..50 {
            let name = random_name();
            let (adj, noun) = name
                .split_once(' ')
                .expect("two words separated by a space");
            assert!(ADJECTIVES.contains(&adj), "unexpected adjective: {adj}");
            assert!(NOUNS.contains(&noun), "unexpected noun: {noun}");
            assert!((1..=80).contains(&name.chars().count()));
            assert!(!name.contains(char::is_control));
        }
    }

    #[test]
    fn random_gradient_seed_is_32_lowercase_hex_chars() {
        for _ in 0..20 {
            let seed = random_gradient_seed();
            assert_eq!(seed.len(), 32);
            assert!(
                seed.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
        }
    }
}
