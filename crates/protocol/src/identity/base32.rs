//! Base32 of Crockford: no I, L, O and U, so that people do not mix up letters and digits.

pub const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The symbol that somebody meant, also in small letters and with the usual mistakes.
pub fn read(character: char) -> Option<u8> {
    let symbol = match character.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    ALPHABET
        .iter()
        .copied()
        .find(|known| char::from(*known) == symbol)
}

/// Groups of four with a hyphen between them.
pub fn grouped(symbols: &[u8]) -> String {
    let groups: Vec<_> = symbols
        .chunks(4)
        .map(|group| group.iter().copied().map(char::from).collect::<String>())
        .collect();
    groups.join("-")
}
