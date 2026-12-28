use lettre::Address;

/// The longest address that SMTP can carry.
const MAX_BYTES: usize = 254;

/// The form in which an address is stored and compared: trimmed and in lower case.
pub fn normalize(input: &str) -> Option<String> {
    let address = input.trim().to_lowercase();
    let is_plain = address.len() <= MAX_BYTES
        && !address.contains(|c: char| c.is_whitespace() || c.is_control())
        && address.parse::<Address>().is_ok();
    is_plain.then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_trimmed_and_lowered() {
        assert_eq!(
            normalize("  Ada@Example.COM "),
            Some("ada@example.com".into())
        );
    }

    #[test]
    fn what_is_not_one_address_is_refused() {
        for input in [
            "",
            "ada",
            "ada@",
            "@example.com",
            "ada@example.com,eve@example.com",
            "ada @example.com",
            "ada@example.com\r\nBcc: eve@example.com",
            &format!("{}@example.com", "a".repeat(250)),
        ] {
            assert_eq!(normalize(input), None, "{input:?}");
        }
    }
}
