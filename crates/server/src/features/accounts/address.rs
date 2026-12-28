use lettre::Address;

/// The longest address that SMTP can carry, and the longest part before the `@`.
const MAX_BYTES: usize = 254;
const MAX_LOCAL_BYTES: usize = 64;
/// What the part before the `@` may hold besides letters, digits and single dots.
const LOCAL_SYMBOLS: &[u8] = b"!#$%&'*+-/=?^_`{|}~";

/// The form in which an address is stored and compared: in lower case, with the domain in its
/// IDNA ASCII form. Before the `@` only ASCII counts, because letters of other scripts and
/// invisible characters make addresses that look alike, and many mail servers refuse them.
pub fn normalize(input: &str) -> Option<String> {
    let (local, domain) = input.trim().rsplit_once('@')?;
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || LOCAL_SYMBOLS.contains(&byte);
    let local_is_plain = local.len() <= MAX_LOCAL_BYTES
        && local
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(is_plain));
    if !local_is_plain {
        return None;
    }
    let domain = idna::domain_to_ascii_strict(domain).ok()?;
    let address = format!("{}@{domain}", local.to_ascii_lowercase());
    (address.len() <= MAX_BYTES && address.parse::<Address>().is_ok()).then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_trimmed_and_lowered() {
        assert_eq!(
            normalize("  Ada.O'Brien+news@Example.COM "),
            Some("ada.o'brien+news@example.com".into())
        );
    }

    #[test]
    fn a_domain_is_stored_in_its_ascii_form() {
        let ascii = Some("ada@xn--bcher-kva.example".into());

        // Composed and decomposed letters are one domain.
        for input in [
            "ada@bücher.example",
            "ada@BU\u{308}CHER.example",
            "ada@xn--bcher-kva.example",
        ] {
            assert_eq!(normalize(input), ascii, "{input}");
        }
        // Characters that look like others, or like nothing, leave no trace.
        for input in ["ada@ｅｘａｍｐｌｅ.com", "ada@exam\u{ad}ple.com"] {
            assert_eq!(normalize(input), Some("ada@example.com".into()), "{input}");
        }
    }

    #[test]
    fn what_is_not_one_address_in_ascii_before_the_at_is_refused() {
        for input in [
            "",
            "ada",
            "ada@",
            "@example.com",
            "ada@example.com,eve@example.com",
            "ada@eve@example.com",
            "ada @example.com",
            "ada@example.com\r\nBcc: eve@example.com",
            "ada\u{0}@example.com",
            "ada\u{200b}@example.com",
            "ａｄａ@example.com",
            "üser@example.com",
            "İda@example.com",
            "ß@example.com",
            "\"ada\"@example.com",
            ".ada@example.com",
            "a..da@example.com",
            "ada@example.com.",
            "ada@exa mple.com",
            "ada@exam\u{200d}ple.com",
            "ada@[192.0.2.1]",
            &format!("{}@example.com", "a".repeat(65)),
            &format!("ada@{}.com", "a".repeat(64)),
        ] {
            assert_eq!(normalize(input), None, "{input:?}");
        }
    }
}
