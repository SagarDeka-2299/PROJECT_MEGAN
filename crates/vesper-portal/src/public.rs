//! Public machine routes: `/u/<route>/<rest>` reaches one user's vesperd
//! without a cookie, for other agents (MCP, A2A) and the phone provider
//! (Twilio). `<route>` stands for the user ([`route_of`]); it is derived
//! from their name, not a secret, so only the paths vesperd guards itself
//! (agent tokens, provider signatures) go through ([`allowed`]).

use sha2::{Digest, Sha256};

/// What `<rest>` may be, exactly (besides `telephony/…`).
const ENDPOINTS: &[&str] = &["mcp", "a2a", "healthz", ".well-known/agent-card.json", ".well-known/agent.json"];
/// The only WebSocket path: vesperd answers an upgrade on a path it does not
/// route with its whole control door, which takes a signed-in browser.
const SOCKETS: &[&str] = &["telephony/twilio/media"];

/// `user`'s route: the first 16 hex characters of
/// SHA-256(`vesper-route:<canonical name>`).
pub fn route_of(user: &str) -> String {
    Sha256::digest(format!("vesper-route:{}", crate::auth::canonical(user))).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The account among `names` whose route is `route`.
pub fn user_of<'a>(names: &'a [String], route: &str) -> Option<&'a str> {
    names.iter().map(String::as_str).find(|n| route_of(n) == route)
}

/// `/u/<route>/<rest>` as (`<route>`, `/<rest>` with its query), when
/// `<route>` looks like one.
pub fn split(path: &str) -> Option<(&str, &str)> {
    let after = path.strip_prefix("/u/")?;
    let (route, rest) = after.split_at(after.find('/')?);
    (route.len() == 16 && route.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some((route, rest))
}

/// Whether a machine may reach `rest` (`/<rest>`, query and all): one of
/// [`ENDPOINTS`] or the phone provider's `telephony/…` (plain segments
/// only); an `upgrade` only at [`SOCKETS`].
pub fn allowed(rest: &str, upgrade: bool) -> bool {
    let path = rest.split('?').next().and_then(|p| p.strip_prefix('/')).unwrap_or_default();
    if upgrade {
        return SOCKETS.contains(&path);
    }
    ENDPOINTS.contains(&path) || path.strip_prefix("telephony/").is_some_and(|tail| tail.split('/').all(plain))
}

/// A path segment with nothing to resolve or decode: letters, digits, `-`,
/// `_` and `.`, but not only dots.
fn plain(segment: &str) -> bool {
    !segment.is_empty() && !segment.bytes().all(|b| b == b'.') && segment.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_is_derived_from_the_canonical_name() {
        assert_eq!(route_of("annsmith@gmail.com"), "1a0f5da0e3889bd0"); // printf 'vesper-route:annsmith@gmail.com' | sha256sum
        assert_eq!(route_of(" Ann.Smith@Gmail.com "), "1a0f5da0e3889bd0", "any spelling of the inbox");
        assert_eq!(route_of("bobjones@gmail.com"), "1352f5b9cd1b60ba");
        let names = vec!["annsmith@gmail.com".to_string(), "bobjones@gmail.com".to_string()];
        assert_eq!(user_of(&names, "1352f5b9cd1b60ba"), Some("bobjones@gmail.com"));
        assert_eq!(user_of(&names, "0000000000000000"), None);
    }

    #[test]
    fn public_paths_split_into_route_and_rest() {
        assert_eq!(split("/u/1a0f5da0e3889bd0/mcp?x=1"), Some(("1a0f5da0e3889bd0", "/mcp?x=1")));
        assert_eq!(split("/u/1a0f5da0e3889bd0/"), Some(("1a0f5da0e3889bd0", "/")));
        for bad in ["/u/1A0F5DA0E3889BD0/mcp", "/u/1a0f5da0/mcp", "/u/1a0f5da0e3889bd0", "/u/1a0f5da0e3889bd0?x=/mcp", "/u/1a0f5da0e3889bd0%2Fmcp", "/api/x"] {
            assert_eq!(split(bad), None, "{bad}");
        }
    }

    #[test]
    fn machines_reach_only_what_vesperd_guards_itself() {
        for ok in ["/mcp", "/mcp?session=1", "/a2a", "/healthz", "/.well-known/agent-card.json", "/.well-known/agent.json", "/telephony/twilio/voice", "/telephony/twilio/status?x=/y", "/telephony/twilio/media"] {
            assert!(allowed(ok, false), "{ok}");
        }
        for no in [
            "/", "/api/config", "/index.html", "/classic", "/audio/x.wav", "/voice/v.wav", "/MCP", "/mcp/", "/healthz/x", "/.well-known/other.json", "/telephony/", "/telephony",
            "/telephony/../api/config", "/telephony/./twilio/voice", "/telephony//voice", "/telephony/%2e%2e/api", "/telephony/a\\b",
        ] {
            assert!(!allowed(no, false), "{no}");
        }
        assert!(allowed("/telephony/twilio/media", true), "Twilio's media stream");
        for no in ["/telephony/twilio/voice", "/telephony/other/media", "/mcp", "/healthz", "/"] {
            assert!(!allowed(no, true), "no control door through {no}");
        }
    }
}
