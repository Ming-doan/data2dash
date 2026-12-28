use axum::http::{HeaderMap, header::ORIGIN};

use crate::config::Config;

/// Whether the browser sent the request from our own pages. A browser sends one `Origin`.
pub fn is_ours(headers: &HeaderMap, config: &Config) -> bool {
    let mut origins = headers.get_all(ORIGIN).iter();
    matches!(
        (origins.next(), origins.next()),
        (Some(origin), None) if origin.as_bytes() == config.public_origin.as_bytes()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_origin_header_with_our_address_counts() {
        let config = Config::read(|name| match name {
            "D2D_DATABASE_URL" => Some("postgres://db.example.com/data2dash".into()),
            "D2D_PUBLIC_URL" => Some("https://data.example.com".into()),
            _ => None,
        });
        let config = config.ok().unwrap();
        let is_ours_with = |origins: &[&'static str]| {
            let mut headers = HeaderMap::new();
            for origin in origins {
                headers.append(ORIGIN, origin.parse().unwrap());
            }
            is_ours(&headers, &config)
        };
        let ours = "https://data.example.com";
        let theirs = "https://evil.example.com";

        assert!(is_ours_with(&[ours]));
        assert!(!is_ours_with(&[]));
        assert!(!is_ours_with(&[theirs]));
        assert!(!is_ours_with(&[ours, theirs]));
        assert!(!is_ours_with(&[theirs, ours]));
    }
}
