use crate::domain::{AppError, RobloxExecutableKind};

/// Forbidden patterns indicating cookies, auth tickets, tokens, or `username:password` credentials.
///
/// Even though the application never asks for credentials, users migrating from other tools
/// might accidentally paste a `.ROBLOSECURITY` cookie or token into an alias, note, or link box.
/// We proactively reject storing such data to uphold the zero-credential security guarantee.
const FORBIDDEN_CREDENTIAL_MARKERS: &[&str] = &[
    ".roblosecurity",
    "_|warning:-do-not-share-this",
    "do-not-share-this.--sharing-this-will-allow-someone-to-log-in",
    "rbxauthenticationticket",
    "authorization: bearer",
    "eyjhbgcioi", // base64 JWT header prefix (`{"alg":`)
];

/// Returns `true` if `input` resembles a Roblox security cookie, authentication ticket, or token.
pub fn contains_credential_or_cookie_material(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    if FORBIDDEN_CREDENTIAL_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }

    // Detect long hex/base64-like secret blobs (> 180 contiguous non-whitespace characters without URL prefix)
    for token in input.split_whitespace() {
        let is_url = token.starts_with("https://") || token.starts_with("roblox://");
        if !is_url && token.len() >= 180 {
            return true;
        }
    }

    false
}

/// Validates user-supplied text metadata (alias, group name, note, preset title).
pub fn validate_user_text_field(
    field_name: &str,
    value: &str,
    max_len: usize,
) -> Result<String, AppError> {
    let trimmed = value.trim();
    if trimmed.chars().count() > max_len {
        return Err(AppError::ValidationError {
            reason: format!("{field_name} exceeds maximum length of {max_len} characters."),
        });
    }
    if trimmed.chars().any(|c| c == '\0') {
        return Err(AppError::SecurityViolation {
            reason: format!("{field_name} contains disallowed NUL control characters."),
        });
    }
    if contains_credential_or_cookie_material(trimmed) {
        return Err(AppError::SecurityViolation {
            reason: format!(
                "{field_name} appears to contain authentication cookie or token data. Roblox Session Manager never accepts or stores credentials."
            ),
        });
    }
    Ok(trimmed.to_string())
}

/// Strictly validates optional user-supplied Roblox game links for official URI launching.
///
/// Allowed forms:
/// - `""` (empty: opens official Roblox app home)
/// - `roblox://experiences/start?placeId=<digits>[&gameInstanceId=<uuid>][&linkCode=<digits_or_alnum>]`
/// - `roblox://placeId=<digits>...`
/// - `https://www.roblox.com/games/<digits>...` or `https://roblox.com/games/<digits>...`
///   (converted cleanly or passed safely to official handler without credentials)
///
/// Explicitly rejects:
/// - `file://`, `javascript:`, `cmd`, `powershell`, UNC paths `\\`, arbitrary HTTP/HTTPS hosts
/// - Any URL containing authentication tickets, cookies, quotes, or command-injection characters.
pub fn validate_official_roblox_link(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    if trimmed.len() > 512 {
        return Err(AppError::ValidationError {
            reason: "Game link exceeds 512 characters.".to_string(),
        });
    }

    if contains_credential_or_cookie_material(trimmed) {
        return Err(AppError::SecurityViolation {
            reason: "Game link contains authentication ticket or cookie material. Only public placeId / experience links are allowed.".to_string(),
        });
    }

    // Block control chars, quotes, shell metacharacters, or CLI flag injection.
    const DISALLOWED_CHARS: &[char] = &[
        '"', '\'', '`', '|', ';', '<', '>', '\r', '\n', '\0', ' ', '\t', '\\',
    ];
    if trimmed.chars().any(|c| DISALLOWED_CHARS.contains(&c)) {
        return Err(AppError::SecurityViolation {
            reason:
                "Game link contains disallowed whitespace, path separators, or shell characters."
                    .to_string(),
        });
    }

    let lower = trimmed.to_ascii_lowercase();

    // Disallow `roblox-player:` raw bootstrapper argument strings (which carry `launchmode` / `+` flags or tickets).
    if lower.starts_with("roblox://") {
        let rest = &trimmed["roblox://".len()..];
        if rest.is_empty() || rest.contains("..") || rest.contains('@') {
            return Err(AppError::SecurityViolation {
                reason: "Malformed roblox:// URI.".to_string(),
            });
        }
        if !rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '?' | '&' | '=' | '-' | '_'))
        {
            return Err(AppError::SecurityViolation {
                reason: "roblox:// URI contains unsupported characters.".to_string(),
            });
        }
        return Ok(trimmed.to_string());
    }

    if let Some(after_scheme) = lower.strip_prefix("https://") {
        let host_and_path = &trimmed["https://".len()..];
        let is_official_games = after_scheme.starts_with("www.roblox.com/games/")
            || after_scheme.starts_with("roblox.com/games/")
            || after_scheme.starts_with("www.roblox.com/share?");
        if !is_official_games {
            return Err(AppError::SecurityViolation {
                reason: "Only official https://www.roblox.com/games/<PlaceId> or roblox:// links are accepted.".to_string(),
            });
        }
        if host_and_path.contains('@') || host_and_path.contains("..") {
            return Err(AppError::SecurityViolation {
                reason: "Game link must not contain userinfo ('@') or traversal segments."
                    .to_string(),
            });
        }
        return Ok(trimmed.to_string());
    }

    // Convenience: if user typed pure digits (a Place ID like `1818`), normalize to `roblox://experiences/start?placeId=1818`.
    if trimmed.len() <= 20 && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Ok(format!("roblox://experiences/start?placeId={trimmed}"));
    }

    Err(AppError::SecurityViolation {
        reason: "Unsupported link scheme. Provide a numeric Place ID, a roblox://experiences/start?placeId=... URI, or an https://www.roblox.com/games/... link.".to_string(),
    })
}

/// Converts a validated official Roblox game link into a `roblox://` protocol URI where possible
/// so Windows opens the registered Roblox Player directly instead of spawning a web browser tab.
pub fn to_launch_protocol_uri(validated_link: &str) -> Result<String, AppError> {
    let clean = validate_official_roblox_link(validated_link)?;
    if clean.is_empty() {
        return Ok("roblox://".to_string());
    }
    if clean.to_ascii_lowercase().starts_with("roblox://") {
        return Ok(clean);
    }

    // Parse `https://[www.]roblox.com/games/<place_id>[/...][?privateServerLinkCode=...]`
    let lower = clean.to_ascii_lowercase();
    if let Some(idx) = lower.find("/games/") {
        let after_games = &clean[idx + "/games/".len()..];
        let digits: String = after_games
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            let mut uri = format!("roblox://experiences/start?placeId={digits}");
            if let Some(q_idx) = clean.find('?') {
                let query = &clean[q_idx + 1..];
                for pair in query.split('&') {
                    if let Some(code) = pair.strip_prefix("privateServerLinkCode=") {
                        if !code.is_empty()
                            && code
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                        {
                            uri.push_str("&linkCode=");
                            uri.push_str(code);
                        }
                    }
                }
            }
            return Ok(uri);
        }
    }

    Ok(clean)
}

/// Classifies an executable path strictly against known official Roblox binaries.
///
/// Ensures CPU/RAM policies are NEVER applied to unrelated system or user processes.
pub fn classify_roblox_executable(exe_path: &str) -> Option<RobloxExecutableKind> {
    let normalized = exe_path.trim().replace('/', "\\").to_ascii_lowercase();
    let basename = normalized.rsplit('\\').next()?;
    match basename {
        "robloxplayerbeta.exe" => Some(RobloxExecutableKind::DesktopPlayer),
        "windows10universal.exe" => {
            // Verify it comes from Roblox UWP package path (`robloxcorporation.roblox`) or a Roblox directory
            // so a hypothetical non-Roblox binary named Windows10Universal.exe is ignored.
            if normalized.contains("roblox") {
                Some(RobloxExecutableKind::StorePlayer)
            } else {
                None
            }
        }
        "robloxplayerlauncher.exe" | "robloxplayerinstaller.exe" => {
            Some(RobloxExecutableKind::LauncherOrUpdater)
        }
        "robloxcrashhandler.exe" => Some(RobloxExecutableKind::CrashHandler),
        _ => None,
    }
}

/// Validates a requested CPU affinity mask against the OS-reported system affinity mask.
pub fn enforce_safe_affinity_mask(requested_mask: u64, system_mask: u64) -> Result<u64, AppError> {
    let effective_system = if system_mask == 0 {
        u64::MAX
    } else {
        system_mask
    };
    let masked = requested_mask & effective_system;
    if masked == 0 {
        return Err(AppError::ValidationError {
            reason: "CPU affinity mask must leave at least one valid logical processor enabled."
                .to_string(),
        });
    }
    Ok(masked)
}
