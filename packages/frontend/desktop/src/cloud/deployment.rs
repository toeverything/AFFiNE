//! Server version and release channel policy for desktop sign-in.

use affine_client::{
    host::{BuildChannel, PlatformKind},
    official_cloud_base_url,
};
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
        let channel = match self {
            Self::Stable => BuildChannel::Stable,
            Self::Beta => BuildChannel::Beta,
            Self::Canary => BuildChannel::Canary,
        };
        official_cloud_base_url(PlatformKind::Desktop, channel)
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

#[cfg(test)]
mod tests {
    use super::*;
    use affine_client::remote::ensure_supported_server_version;

    #[test]
    fn release_channels_pick_official_native_or_current_web_origin() -> anyhow::Result<()> {
        let web = CanonicalOrigin::parse("https://notes.example.com")?;
        for (channel, endpoint) in [
            (DesktopReleaseChannel::Stable, "https://app.affine.pro"),
            (DesktopReleaseChannel::Beta, "https://insider.affine.pro"),
            (DesktopReleaseChannel::Canary, "https://affine.fail"),
        ] {
            assert_eq!(channel.native_endpoint(), endpoint);
            assert_eq!(
                channel.origin(PlatformKind::Desktop, None)?.as_str(),
                endpoint
            );
            assert_eq!(channel.origin(PlatformKind::Web, Some(web.clone()))?, web);
            assert!(channel.origin(PlatformKind::Web, None).is_err());
        }
        Ok(())
    }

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
            " canary ",
        ] {
            assert!(
                ensure_supported_server_version(accepted).is_ok(),
                "{accepted}"
            );
        }
        for rejected in [
            "",
            " CANARY ",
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
            assert!(
                ensure_supported_server_version(rejected).is_err(),
                "{rejected}"
            );
        }
    }
}
