//! The device of a login, as the list of an account's own logins shows it: the browser, the
//! operating system and the kind of device, reduced from the `User-Agent` header of the
//! request that makes the session ([`device_of`]). Each is a value of a closed list, so no
//! text of a request header is stored or shown: what the lists do not hold is none.
//!
//! The device is approximate, because the header is:
//! - a browser built on another's engine reads as that one unless the lists hold it (Brave,
//!   Vivaldi, DuckDuckGo, Ecosia: Chrome or Safari);
//! - the view an app opens a link in reads as the engine's browser, or as none;
//! - an iPad in Safari's default desktop mode reads as macOS on a desktop (iPadOS only where
//!   the header says `iPad`);
//! - an Android phone or tablet that asks for the desktop site reads as Linux on a desktop.

use axum::http::{header, HeaderMap, HeaderValue};

use crate::types::{DeviceKind, SessionDevice};

/// As much of a header as is looked at. The headers of the browsers in the lists are a few
/// hundred bytes; a request can carry one of many kilobytes.
const MAX_HEADER_BYTES: usize = 1024;

/// The browsers a login can be shown with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    Firefox,
    Chrome,
    Safari,
    Edge,
    Opera,
    SamsungInternet,
}

impl Browser {
    pub const ALL: [Self; 6] = [
        Self::Firefox,
        Self::Chrome,
        Self::Safari,
        Self::Edge,
        Self::Opera,
        Self::SamsungInternet,
    ];

    /// The text a session's row holds and the API gives.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Firefox => "Firefox",
            Self::Chrome => "Chrome",
            Self::Safari => "Safari",
            Self::Edge => "Edge",
            Self::Opera => "Opera",
            Self::SamsungInternet => "Samsung Internet",
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.label() == label)
    }
}

/// The operating systems a login can be shown with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
    Android,
    Ios,
    IpadOs,
    ChromeOs,
}

impl Os {
    pub const ALL: [Self; 7] = [
        Self::Windows,
        Self::MacOs,
        Self::Linux,
        Self::Android,
        Self::Ios,
        Self::IpadOs,
        Self::ChromeOs,
    ];

    /// The text a session's row holds and the API gives.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Android => "Android",
            Self::Ios => "iOS",
            Self::IpadOs => "iPadOS",
            Self::ChromeOs => "ChromeOS",
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.label() == label)
    }
}

impl DeviceKind {
    pub const ALL: [Self; 3] = [Self::Desktop, Self::Phone, Self::Tablet];

    /// The text a session's row holds, which is also how the API spells the kind.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Phone => "Phone",
            Self::Tablet => "Tablet",
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.label() == label)
    }
}

/// What is kept of the device a login was made on. Each part is none where the header did
/// not say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Device {
    pub browser: Option<Browser>,
    pub os: Option<Os>,
    pub kind: Option<DeviceKind>,
}

impl Device {
    /// The device a session's row holds (`device_browser`, `device_os`, `device_kind`). A
    /// text this build does not know reads as none: a later release may know more browsers
    /// and systems, and its rows stay behind when this build runs again on a way back.
    pub fn from_stored(browser: Option<&str>, os: Option<&str>, kind: Option<&str>) -> Self {
        Self {
            browser: browser.and_then(Browser::from_label),
            os: os.and_then(Os::from_label),
            kind: kind.and_then(DeviceKind::from_label),
        }
    }
}

impl From<Device> for SessionDevice {
    fn from(device: Device) -> Self {
        Self {
            browser: device.browser.map(|browser| browser.label().to_string()),
            os: device.os.map(|os| os.label().to_string()),
            kind: device.kind,
        }
    }
}

/// The device of a request that makes a session: what its first `User-Agent` header names
/// ([`device_of`]). The header is read as bytes: `HeaderValue::to_str` would refuse a whole
/// header for one byte outside visible ASCII.
pub fn device_from_headers(headers: &HeaderMap) -> Device {
    device_of(headers.get(header::USER_AGENT).map(HeaderValue::as_bytes))
}

/// The device the bytes of a `User-Agent` header name, `None` for a request without one.
/// Every header gives an answer, whatever its bytes; only its first [`MAX_HEADER_BYTES`] are
/// looked at.
///
/// The tokens overlap, so their order decides. An iPhone and an iPad say `like Mac OS X`, so
/// they are asked before the Mac. A header that says `CrOS` is ChromeOS whatever else it
/// says, so it is asked before Android and Linux; Chrome's header on Android says `Linux` as
/// well, so Android is asked before Linux. Edge (`Edg/`, `EdgA/`, `EdgiOS/`), Opera (`OPR/`,
/// `OPT/`, `OPX/`, `Opera Mini`) and Samsung Internet say `Chrome/` too where they run on
/// Chrome's engine, so they are asked before Chrome. On an iPhone and an iPad, Chrome and
/// Firefox name themselves `CriOS/` and `FxiOS/`. Nearly every header says `Safari/`, so
/// Safari is asked last, and only a header that also says `Version/` is Safari's: the views
/// apps open a link in say `Safari/` without it. A headless Chrome is no browser anyone logs
/// in with.
///
/// The kind follows the system: an iPhone is a phone and an iPad a tablet; an Android device
/// is a phone if its header says `Mobile` (Firefox says `Tablet` on a tablet, Chrome
/// nothing); every other system in the list runs on a desktop.
pub fn device_of(user_agent: Option<&[u8]>) -> Device {
    let Some(header) = user_agent else {
        return Device::default();
    };
    let header = header.get(..MAX_HEADER_BYTES).unwrap_or(header);
    let has = |token: &str| {
        header
            .windows(token.len())
            .any(|window| window == token.as_bytes())
    };
    let os = if has("iPhone") {
        Some(Os::Ios)
    } else if has("iPad") {
        Some(Os::IpadOs)
    } else if has("CrOS") {
        Some(Os::ChromeOs)
    } else if has("Android") {
        Some(Os::Android)
    } else if has("Windows NT") {
        Some(Os::Windows)
    } else if has("Mac OS X") {
        Some(Os::MacOs)
    } else if has("Linux") {
        Some(Os::Linux)
    } else {
        None
    };
    let browser = if has("HeadlessChrome/") {
        None
    } else if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        Some(Browser::Edge)
    } else if has("OPR/") || has("OPT/") || has("OPX/") || has("Opera Mini") {
        Some(Browser::Opera)
    } else if has("SamsungBrowser/") {
        Some(Browser::SamsungInternet)
    } else if has("Chrome/") || has("CriOS/") {
        Some(Browser::Chrome)
    } else if has("Firefox/") || has("FxiOS/") {
        Some(Browser::Firefox)
    } else if has("Version/") && has("Safari/") {
        Some(Browser::Safari)
    } else {
        None
    };
    let kind = os.map(|os| match os {
        Os::Ios => DeviceKind::Phone,
        Os::IpadOs => DeviceKind::Tablet,
        Os::Android if has("Mobile") => DeviceKind::Phone,
        Os::Android => DeviceKind::Tablet,
        Os::Windows | Os::MacOs | Os::Linux | Os::ChromeOs => DeviceKind::Desktop,
    });
    Device { browser, os, kind }
}

#[cfg(test)]
mod tests {
    use super::Browser::{Chrome, Edge, Firefox, Opera, Safari, SamsungInternet};
    use super::Os::{Android, ChromeOs, Ios, IpadOs, Linux, MacOs, Windows};
    use super::*;
    use crate::types::DeviceKind::{Desktop, Phone, Tablet};
    use rand::{Rng, RngCore, SeedableRng};

    /// A header, and the browser, system and kind it reduces to.
    type Row = (
        &'static str,
        Option<Browser>,
        Option<Os>,
        Option<DeviceKind>,
    );

    /// Headers as their browsers send them, each group under the page it is copied from,
    /// character for character (a `\` at a line's end only breaks the line here). A row that
    /// is put together from a documented format, and not copied, says "composed" and from
    /// what. The versions of the composed rows are the releases of 2026-12-02: Firefox 161
    /// (firefox.com/releases), Chrome 158 (chromiumdash.appspot.com, channel Stable).
    const ROWS: &[Row] = &[
        // MDN, "User-Agent header":
        // https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/User-Agent
        // Firefox on Windows.
        (
            "Mozilla/5.0 (Windows NT 6.1; Win64; x64; rv:47.0) Gecko/20100101 Firefox/47.0",
            Some(Firefox),
            Some(Windows),
            Some(Desktop),
        ),
        // Chrome's reduced header, on macOS, Windows and an Android phone.
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like \
             Gecko) Chrome/143.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(MacOs),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/143.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Windows),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/143.0.0.0 Mobile Safari/537.36",
            Some(Chrome),
            Some(Android),
            Some(Phone),
        ),
        // Chrome on Android as it was before the reduction.
        (
            "Mozilla/5.0 (Linux; Android 16; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/143.0.12.45 Mobile Safari/537.36",
            Some(Chrome),
            Some(Android),
            Some(Phone),
        ),
        // Chrome on Linux, before the reduction.
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/51.0.2704.103 Safari/537.36",
            Some(Chrome),
            Some(Linux),
            Some(Desktop),
        ),
        // Opera on macOS, Windows, an Android phone and Linux.
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like \
             Gecko) Chrome/139.0.0.0 Safari/537.36 OPR/124.0.0.0 (Edition developer)",
            Some(Opera),
            Some(MacOs),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/139.0.0.0 Safari/537.36 OPR/124.0.0.0 (Edition developer)",
            Some(Opera),
            Some(Windows),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/140.0.0.0 Mobile Safari/537.36 OPR/92.0.0.0",
            Some(Opera),
            Some(Android),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/51.0.2704.106 Safari/537.36 OPR/38.0.2220.41",
            Some(Opera),
            Some(Linux),
            Some(Desktop),
        ),
        // Edge on macOS, Windows and an Android phone.
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like \
             Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0",
            Some(Edge),
            Some(MacOs),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0",
            Some(Edge),
            Some(Windows),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/141.0.0.0 Mobile Safari/537.36 EdgA/141.0.0.0",
            Some(Edge),
            Some(Android),
            Some(Phone),
        ),
        // Safari on a Mac and on an iPhone, which says `like Mac OS X`.
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) Version/26.0 Safari/605.1.15",
            Some(Safari),
            Some(MacOs),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) Version/26.0 Mobile/15E148 Safari/604.1",
            Some(Safari),
            Some(Ios),
            Some(Phone),
        ),
        // A crawler and two tools.
        (
            "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
            None,
            None,
            None,
        ),
        ("curl/7.64.1", None, None, None),
        ("PostmanRuntime/7.26.5", None, None, None),
        // MDN, "Firefox user agent string reference":
        // https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/User-Agent/Firefox
        // Firefox on Linux, on an Android phone and tablet (no `Linux` there), on an iPhone
        // and an iPod touch.
        (
            "Mozilla/5.0 (X11; Linux x86_64; rv:10.0) Gecko/20100101 Firefox/10.0",
            Some(Firefox),
            Some(Linux),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Android 4.4; Mobile; rv:41.0) Gecko/41.0 Firefox/41.0",
            Some(Firefox),
            Some(Android),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (Android 4.4; Tablet; rv:41.0) Gecko/41.0 Firefox/41.0",
            Some(Firefox),
            Some(Android),
            Some(Tablet),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 8_3 like Mac OS X) AppleWebKit/600.1.4 (KHTML, \
             like Gecko) FxiOS/1.0 Mobile/12F69 Safari/600.1.4",
            Some(Firefox),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (iPod touch; CPU iPhone OS 8_3 like Mac OS X) AppleWebKit/600.1.4 \
             (KHTML, like Gecko) FxiOS/1.0 Mobile/12F69 Safari/600.1.4",
            Some(Firefox),
            Some(Ios),
            Some(Phone),
        ),
        // Firefox on an iPad, which asks for desktop sites as Safari on an iPad does: the
        // header of Safari on a Mac.
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_4) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) Version/13.1 Safari/605.1.15",
            Some(Safari),
            Some(MacOs),
            Some(Desktop),
        ),
        // Firefox OS: a browser of the list on a system that is not in it.
        (
            "Mozilla/5.0 (Mobile; rv:15.0) Gecko/15.0 Firefox/15.0",
            Some(Firefox),
            None,
            None,
        ),
        // Composed from that page's formats for Windows, macOS and Linux ("Windows NT x.y;
        // Win64; x64", "Macintosh; Intel Mac OS X x.y", "X11; Linux x86_64"), with the
        // version of the current Firefox.
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:161.0) Gecko/20100101 Firefox/161.0",
            Some(Firefox),
            Some(Windows),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:161.0) Gecko/20100101 \
             Firefox/161.0",
            Some(Firefox),
            Some(MacOs),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64; rv:161.0) Gecko/20100101 Firefox/161.0",
            Some(Firefox),
            Some(Linux),
            Some(Desktop),
        ),
        // Composed from the same format with FreeBSD as the platform: `X11` alone names no
        // system of the list.
        (
            "Mozilla/5.0 (X11; FreeBSD amd64; rv:161.0) Gecko/20100101 Firefox/161.0",
            Some(Firefox),
            None,
            None,
        ),
        // The Chromium Projects, "User-Agent Reduction":
        // https://www.chromium.org/updates/ua-reduction/
        // Chrome's reduced header on an Android tablet: no `Mobile`.
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/93.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Android),
            Some(Tablet),
        ),
        // Composed from that page's reduced desktop format, "Mozilla/5.0 (<unifiedPlatform>)
        // AppleWebKit/537.36 (KHTML, like Gecko) Chrome/<majorVersion>.0.0.0 Safari/537.36",
        // with its platform values for ChromeOS ("X11; CrOS x86_64 14541.0.0"), Linux and
        // Windows and the version of the current Chrome.
        (
            "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/158.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(ChromeOs),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/158.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Linux),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/158.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Windows),
            Some(Desktop),
        ),
        // Composed: that format with the product token of a headless Chrome,
        // "HeadlessChrome/60.0.3082.0" (https://developer.chrome.com/blog/headless-chrome),
        // in the place of Chrome's.
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             HeadlessChrome/60.0.3082.0 Safari/537.36",
            None,
            Some(Linux),
            Some(Desktop),
        ),
        // Microsoft Learn, "Detecting Microsoft Edge from your website":
        // https://learn.microsoft.com/en-us/microsoft-edge/web-platform/user-agent-guidance
        // Edge on Windows.
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/120.0.0.0 Safari/537.36 Edg/120.0.0.0",
            Some(Edge),
            Some(Windows),
            Some(Desktop),
        ),
        // Composed as that page says for Linux ("The format is the same as the Chromium user
        // agent with the addition of a new `Edg` token at the end"), from Chrome's composed
        // header on Linux above.
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/158.0.0.0 Safari/537.36 Edg/158.0.0.0",
            Some(Edge),
            Some(Linux),
            Some(Desktop),
        ),
        // Samsung Developer, "User-Agent String Format":
        // https://developer.samsung.com/internet/user-agent-string-format.html
        // Samsung Internet on a phone, on a tablet under 10.1 inches, on a larger tablet (and
        // with DeX, and where the desktop site is asked for: the header of a Linux desktop),
        // and on Windows.
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             SamsungBrowser/30.0 Chrome/143.0.0.0 Mobile Safari/537.36",
            Some(SamsungInternet),
            Some(Android),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             SamsungBrowser/30.0 Chrome/143.0.0.0 Safari/537.36",
            Some(SamsungInternet),
            Some(Android),
            Some(Tablet),
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             SamsungBrowser/30.0 Chrome/143.0.0.0 Safari/537.36",
            Some(SamsungInternet),
            Some(Linux),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             SamsungBrowser/31.0 Chrome/148.0.0.0 Safari/537.36",
            Some(SamsungInternet),
            Some(Windows),
            Some(Desktop),
        ),
        // Brave's wiki, "User Agents": https://github.com/brave/brave-browser/wiki/User-Agents
        // Brave on Windows and on Linux says Chrome; on Android with the desktop site asked
        // for, a Linux desktop; on an iPhone Safari, and with the desktop site asked for
        // there, Safari on a Mac.
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/137.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Windows),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/136.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Linux),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/137.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Linux),
            Some(Desktop),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) Version/26.5 Mobile/15E148 Safari/604.1 Brave",
            Some(Safari),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) Version/26.5 Safari/605.1.15 Brave",
            Some(Safari),
            Some(MacOs),
            Some(Desktop),
        ),
        // DeviceAtlas, "List of Mobile Browser User-Agent Strings" (2026):
        // https://deviceatlas.com/blog/mobile-browser-user-agent-strings
        // Chrome, Firefox, Edge and Opera on an iPhone.
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 26_6_1 like Mac OS X) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) CriOS/153.0.8010.24 Mobile/15E148 Safari/604.1",
            Some(Chrome),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) FxiOS/155.0 Mobile/15E148 Safari/604.1",
            Some(Firefox),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 26_6_2 like Mac OS X) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) EdgiOS/153.0.4234.32 Version/26.0 Mobile/15E148 Safari/604.1",
            Some(Edge),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) Version/26.6 Mobile/15E148 Safari/604.1 OPT/6.7.2",
            Some(Opera),
            Some(Ios),
            Some(Phone),
        ),
        // Firefox on an Android phone: `Android` without `Linux`.
        (
            "Mozilla/5.0 (Android 16; Mobile; rv:155.0) Gecko/155.0 Firefox/155.0",
            Some(Firefox),
            Some(Android),
            Some(Phone),
        ),
        // Opera GX on an Android phone.
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/153.0.0.0 Mobile Safari/537.36 OPX/3.3",
            Some(Opera),
            Some(Android),
            Some(Phone),
        ),
        // Chrome on an Android tablet.
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/152.0.0.0 Safari/537.36",
            Some(Chrome),
            Some(Android),
            Some(Tablet),
        ),
        // Views that apps open a link in. On an iPhone and an iPad, without `Safari/` or
        // without `Version/`: no browser. Facebook's is the longest header here.
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) Mobile/15E148",
            None,
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (iPad; CPU OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) Mobile/15E148",
            None,
            Some(IpadOs),
            Some(Tablet),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 26_6_1 like Mac OS X) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) Mobile/23G83 Safari/604.1 [FBAN/FBIOS;FBAV/577.1.0.69.74;\
             FBBV/1058113930;FBDV/iPhone18,2;FBMD/iPhone;FBSN/iOS;FBSV/26.6.1;FBSS/3;FBID/phone;\
             FBLC/en_US;FBOP/5;FBRV/1062855898;IABMV/1]",
            None,
            Some(Ios),
            Some(Phone),
        ),
        // On Android, a WebView (`; wv)`): the engine's browser.
        (
            "Mozilla/5.0 (Linux; Android 16; SM-A566B Build/BP4A.251205.006; wv) \
             AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/151.0.7922.199 Mobile \
             Safari/537.36",
            Some(Chrome),
            Some(Android),
            Some(Phone),
        ),
        // DuckDuckGo on an iPhone and on Android, Ecosia on an iPhone: the engine's browser.
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) Version/26.6 Mobile/15E148 Safari/604.1 Ddg/26.6",
            Some(Safari),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (Linux; Android 13) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 \
             Chrome/151.0.7922.199 Mobile DuckDuckGo/5 Safari/537.36",
            Some(Chrome),
            Some(Android),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 26_6_1 like Mac OS X) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) Version/26.6.1 Mobile/15E148 Safari/604.1 (Ecosia \
             ios@12.5.0.3262)",
            Some(Safari),
            Some(Ios),
            Some(Phone),
        ),
        // Composed: the Google app on an iPhone, which Gmail opens links in. Mobile Safari's
        // header of this list (`iPhone OS 18_6`) with its `Version/26.0` replaced by the
        // app's token `GSA/` and a made-up version. The DeviceAtlas page above says, under
        // "How do I tell an in-app browser from Safari?", that the Google app's view keeps
        // `Safari/604.1` and drops `Version/`; no page found documents the app's whole
        // header.
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, \
             like Gecko) GSA/399.0.810462812 Mobile/15E148 Safari/604.1",
            None,
            Some(Ios),
            Some(Phone),
        ),
        // Composed: Chrome on an iPad that asks for mobile sites, from Chrome's header on an
        // iPhone and the platform of the iPad's view, both above.
        (
            "Mozilla/5.0 (iPad; CPU OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) CriOS/153.0.8010.24 Mobile/15E148 Safari/604.1",
            Some(Chrome),
            Some(IpadOs),
            Some(Tablet),
        ),
        // 51Degrees, "Missing iPad tablet web traffic?":
        // https://51degrees.com/blog/missing-ipad-tablet-web-traffic
        // Safari on an iPad that asks for mobile sites, and in its default, the desktop mode.
        (
            "Mozilla/5.0 (iPad; CPU OS 12_3_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) Version/12.1.1 Mobile/15E148 Safari/604.1",
            Some(Safari),
            Some(IpadOs),
            Some(Tablet),
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) Version/13.0 Safari/605.1.15",
            Some(Safari),
            Some(MacOs),
            Some(Desktop),
        ),
        // Chromium's source, docs/ios/user_agent.md:
        // https://chromium.googlesource.com/chromium/src/+/HEAD/docs/ios/user_agent.md
        // Chrome on an iPhone, and with the desktop site asked for.
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 10_3 like Mac OS X) AppleWebKit/602.1.50 (KHTML, \
             like Gecko) CriOS/56.0.2924.75 Mobile/14E5239e Safari/602.1",
            Some(Chrome),
            Some(Ios),
            Some(Phone),
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_13_5) AppleWebKit/605.1.15 (KHTML, like \
             Gecko) CriOS/85 Version/11.1.1 Safari/605.1.15",
            Some(Chrome),
            Some(MacOs),
            Some(Desktop),
        ),
        // Opera Help, "Opera Mini Request Headers": https://help.opera.com/en/?p=83163
        // Opera Mini through Opera's servers. It says neither `Mobile` nor `Tablet`, so the
        // phone it runs on reads as a tablet.
        (
            "Opera/9.80 (Android; Opera Mini/8.0.1807/36.1609; U; en) Presto/2.12.423 \
             Version/12.16",
            Some(Opera),
            Some(Android),
            Some(Tablet),
        ),
        // No header text at all.
        ("", None, None, None),
    ];

    fn reduced(header: &str) -> (Option<Browser>, Option<Os>, Option<DeviceKind>) {
        let device = device_of(Some(header.as_bytes()));
        (device.browser, device.os, device.kind)
    }

    #[test]
    fn a_header_reduces_to_its_browser_system_and_kind() {
        for (header, browser, os, kind) in ROWS {
            assert_eq!(reduced(header), (*browser, *os, *kind), "{header}");
        }
        assert_eq!(device_of(None), Device::default());
        assert_eq!(
            Device::default(),
            Device {
                browser: None,
                os: None,
                kind: None
            }
        );
    }

    /// The table holds every value of the lists, so a value the reducer never gives would
    /// show here, and every pairing the plan names: each browser on each system it runs on.
    #[test]
    fn the_table_covers_every_browser_system_and_kind() {
        let has = |browser: Browser, os: Os| {
            ROWS.iter()
                .any(|row| row.1 == Some(browser) && row.2 == Some(os))
        };
        for (browser, systems) in [
            (Firefox, &[Windows, MacOs, Linux, Android, Ios][..]),
            (
                Chrome,
                &[Windows, MacOs, Linux, ChromeOs, Android, Ios, IpadOs][..],
            ),
            (Safari, &[MacOs, Ios, IpadOs][..]),
            (Edge, &[Windows, MacOs, Linux, Android, Ios][..]),
            (Opera, &[Windows, MacOs, Linux, Android, Ios][..]),
            (SamsungInternet, &[Windows, Linux, Android][..]),
        ] {
            for os in systems {
                assert!(has(browser, *os), "{browser:?} on {os:?}");
            }
        }
        for browser in Browser::ALL {
            assert!(ROWS.iter().any(|row| row.1 == Some(browser)), "{browser:?}");
        }
        for os in Os::ALL {
            assert!(ROWS.iter().any(|row| row.2 == Some(os)), "{os:?}");
        }
        for kind in DeviceKind::ALL {
            assert!(ROWS.iter().any(|row| row.3 == Some(kind)), "{kind:?}");
        }
    }

    /// The labels are the lists the plan decided, in a row's columns as they stand there
    /// (`sessions_device_browser_length` and its like: at most 32 characters), and each reads
    /// back as its value. The `match`es are there for the compiler: it refuses a value that
    /// `ALL` would lack.
    #[test]
    fn the_labels_are_the_closed_lists() {
        let browser = |browser: Browser| match browser {
            Firefox | Chrome | Safari | Edge | Opera | SamsungInternet => browser.label(),
        };
        let os = |os: Os| match os {
            Windows | MacOs | Linux | Android | Ios | IpadOs | ChromeOs => os.label(),
        };
        let kind = |kind: DeviceKind| match kind {
            Desktop | Phone | Tablet => kind.label(),
        };
        assert_eq!(
            Browser::ALL.map(browser),
            [
                "Firefox",
                "Chrome",
                "Safari",
                "Edge",
                "Opera",
                "Samsung Internet"
            ]
        );
        assert_eq!(
            Os::ALL.map(os),
            ["Windows", "macOS", "Linux", "Android", "iOS", "iPadOS", "ChromeOS"]
        );
        assert_eq!(DeviceKind::ALL.map(kind), ["Desktop", "Phone", "Tablet"]);
        for known in Browser::ALL {
            assert_eq!(Browser::from_label(known.label()), Some(known));
            assert!(known.label().chars().count() <= 32);
        }
        for known in Os::ALL {
            assert_eq!(Os::from_label(known.label()), Some(known));
            assert!(known.label().chars().count() <= 32);
        }
        for known in DeviceKind::ALL {
            assert_eq!(DeviceKind::from_label(known.label()), Some(known));
            // The API spells the kind as the row does.
            assert_eq!(serde_json::to_value(known).unwrap(), known.label());
        }
    }

    /// What a row holds reads back as what was stored, and a text this build does not know
    /// as none, each column by itself: another spelling, a value of a later release, the
    /// empty text.
    #[test]
    fn a_stored_value_this_build_does_not_know_reads_as_none() {
        for (header, browser, os, kind) in ROWS {
            let stored = Device::from_stored(
                browser.map(Browser::label),
                os.map(Os::label),
                kind.map(DeviceKind::label),
            );
            assert_eq!(stored, device_of(Some(header.as_bytes())), "{header}");
        }
        let firefox_on_a_phone = Device {
            browser: Some(Firefox),
            os: None,
            kind: Some(Phone),
        };
        assert_eq!(
            Device::from_stored(Some("Firefox"), Some("HarmonyOS"), Some("Phone")),
            firefox_on_a_phone
        );
        for unknown in ["Vivaldi", "firefox", "FIREFOX", " Firefox", "", "Phone"] {
            assert_eq!(
                Device::from_stored(Some(unknown), Some(unknown), Some("Watch")),
                Device::default(),
                "{unknown}"
            );
        }
        let api = SessionDevice::from(Device::from_stored(
            Some("Samsung Internet"),
            Some("Symbian"),
            Some("Tablet"),
        ));
        assert_eq!(
            serde_json::to_value(api).unwrap(),
            serde_json::json!({"browser": "Samsung Internet", "os": null, "kind": "Tablet"})
        );
    }

    /// Only the header's first [`MAX_HEADER_BYTES`] are looked at: a token that begins
    /// within them and ends after them is not one, and what comes after them is not read.
    #[test]
    fn a_long_header_is_read_up_to_its_cap() {
        let firefox_on_linux = "Mozilla/5.0 (X11; Linux x86_64; rv:161.0) Firefox/161.0";
        let known = (Some(Firefox), Some(Linux), Some(Desktop));
        assert_eq!(reduced(firefox_on_linux), known);
        let padded = |before: usize| {
            let mut header = " ".repeat(before);
            header.push_str(firefox_on_linux);
            header.push_str(&"x".repeat(8192));
            header
        };
        // So far in, the cap is right behind the browser's token `Firefox/`.
        let fits = MAX_HEADER_BYTES - firefox_on_linux.len() + "161.0".len();
        assert_eq!(reduced(&padded(0)), known);
        assert_eq!(reduced(&padded(fits)), known);
        // One byte further, that token lacks its last byte.
        assert_eq!(
            reduced(&padded(fits + 1)),
            (None, Some(Linux), Some(Desktop))
        );
        assert_eq!(reduced(&padded(MAX_HEADER_BYTES)), (None, None, None));
        assert_eq!(reduced(&padded(8000)), (None, None, None));
    }

    /// Whatever the bytes, the reducer returns: every row of the table cut at each of its
    /// lengths, with a byte above 127 at each of its places, and with a character of several
    /// bytes cut inside; and headers of random bytes, shorter and longer than the cap.
    #[test]
    fn arbitrary_bytes_reduce_without_a_panic() {
        for (header, ..) in ROWS {
            let bytes = header.as_bytes();
            for cut in 0..=bytes.len() {
                device_of(Some(&bytes[..cut]));
                device_of(Some(&bytes[cut..]));
            }
            for at in 0..bytes.len() {
                let mut changed = bytes.to_vec();
                changed[at] = 0xff;
                device_of(Some(&changed));
                let mut with_umlauts = bytes[..at].to_vec();
                with_umlauts.extend_from_slice("Grüße €".as_bytes());
                for cut in at..=with_umlauts.len() {
                    device_of(Some(&with_umlauts[..cut]));
                }
            }
        }
        let mut random = rand::rngs::StdRng::seed_from_u64(0x5e55_1045);
        for _ in 0..2000 {
            let mut bytes = vec![0u8; random.gen_range(0..3 * MAX_HEADER_BYTES)];
            random.fill_bytes(&mut bytes);
            device_of(Some(&bytes));
        }
        // Random bytes around the tokens themselves, so the branches behind them run too.
        let tokens = [
            "iPhone",
            "iPad",
            "CrOS",
            "Android",
            "Windows NT",
            "Mac OS X",
            "Linux",
            "Mobile",
            "HeadlessChrome/",
            "Edg/",
            "OPR/",
            "SamsungBrowser/",
            "Chrome/",
            "Firefox/",
            "Version/",
            "Safari/",
        ];
        for _ in 0..2000 {
            let mut bytes = Vec::new();
            for _ in 0..random.gen_range(0..6) {
                let mut noise = vec![0u8; random.gen_range(0..40)];
                random.fill_bytes(&mut noise);
                bytes.extend_from_slice(&noise);
                bytes.extend_from_slice(tokens[random.gen_range(0..tokens.len())].as_bytes());
            }
            let device = device_of(Some(&bytes));
            // A kind is given exactly where a system is.
            assert_eq!(device.kind.is_some(), device.os.is_some());
        }
    }

    /// A header that is no visible ASCII (which `HeaderValue::to_str` refuses whole) is read
    /// like any other: the bytes around its tokens do not matter.
    #[test]
    fn a_header_with_bytes_outside_ascii_is_reduced_all_the_same() {
        let mut header = b"Mozilla/5.0 (X11; Linux x86_64; M\xfcnchen \xf0\x9f\x8f\xb3) ".to_vec();
        header.extend_from_slice(b"Gecko/20100101 Firefox/161.0");
        assert!(std::str::from_utf8(&header).is_err());
        assert_eq!(
            device_of(Some(&header)),
            Device {
                browser: Some(Firefox),
                os: Some(Linux),
                kind: Some(Desktop)
            }
        );
    }
}
