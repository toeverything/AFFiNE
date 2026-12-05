//! Server version and release channel policy for desktop sign-in.

use affine_client::host::PlatformKind;
use affine_store::CanonicalOrigin;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DesktopReleaseChannel {
    #[default]
    Stable,
    Beta,
    Canary,
}

impl DesktopReleaseChannel {
    pub fn build() -> Self {
        match option_env!("AFFINE_RELEASE_CHANNEL") {
            Some("beta") => Self::Beta,
            Some("canary") => Self::Canary,
            _ => Self::Stable,
        }
    }

    pub const fn native_endpoint(self) -> &'static str {
        match self {
            Self::Stable => "https://app.affine.pro",
            Self::Beta => "https://insider.affine.pro",
            Self::Canary => "https://affine.fail",
        }
    }

    pub fn origin(
        self,
        platform: PlatformKind,
        web_origin: Option<CanonicalOrigin>,
    ) -> anyhow::Result<CanonicalOrigin> {
        if platform == PlatformKind::Web {
            return web_origin
                .ok_or_else(|| anyhow::anyhow!("The Web host must supply its own origin."));
        }
        Ok(CanonicalOrigin::parse(self.native_endpoint())?)
    }
}

const MINIMUM: (u64, u64, u64) = (0, 27, 5);

pub(super) fn require_supported_version(raw: &str) -> anyhow::Result<()> {
    if supported_version(raw) {
        return Ok(());
    }
    let version: String = raw.chars().filter(|ch| !ch.is_control()).take(48).collect();
    let version = if version.is_empty() {
        "unknown"
    } else {
        version.as_str()
    };
    let (major, minor, patch) = MINIMUM;
    anyhow::bail!(
        "Unsupported server version ({version}). Requires {major}.{minor}.{patch} or later."
    );
}

fn supported_version(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("canary") {
        return true;
    }
    let raw = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
    let (version, build) = raw
        .split_once('+')
        .map_or((raw, None), |(left, right)| (left, Some(right)));
    if build.is_some_and(|value| !valid_identifiers(value)) {
        return false;
    }
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(left, right)| (left, Some(right)));
    if pre.is_some_and(|value| !valid_identifiers(value)) {
        return false;
    }
    let mut parts = core.split('.');
    let Some(version) = parts
        .next()
        .and_then(number)
        .zip(parts.next().and_then(number))
        .zip(parts.next().and_then(number))
        .map(|((major, minor), patch)| (major, minor, patch))
    else {
        return false;
    };
    parts.next().is_none() && version >= MINIMUM
}

fn number(value: &str) -> Option<u64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn valid_identifiers(value: &str) -> bool {
    value.split('.').all(|id| {
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_current_channels_and_rejects_old_or_malformed_versions() {
        for accepted in [
            "0.27.5",
            "0.27.5-0",
            "0.27.5-rc.1",
            "0.27.5-alpha.4",
            "0.27.5-beta.5",
            "0.27.5-canary.238",
            "v0.27.6",
            " V0.27.6 ",
            "0.27.05",
            "0.28.0",
            "0.28.0-03",
            "1.0.0+build.01",
            "2026.11.30-canary.907",
            "canary",
            " CANARY ",
        ] {
            assert!(supported_version(accepted), "{accepted}");
        }
        for rejected in [
            "",
            "vague",
            "0.27.4",
            "v0.27.4",
            "0.27.4-beta.9",
            "0.27.4+canary",
            "0.27",
            "0.27.5.0",
            "0.27.5-",
            "0.27.5-beta.",
            "0.27.5-rc. 1",
            "0.28.0+",
        ] {
            assert!(!supported_version(rejected), "{rejected}");
        }
    }
}
