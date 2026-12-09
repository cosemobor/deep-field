//! Windows error codes (HRESULTs) from `IDesktopWallpaper`, classified and
//! described. Pure code, compiled and tested on every platform.

/// `E_ACCESSDENIED`
pub const E_ACCESSDENIED: u32 = 0x8007_0005;
/// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`
pub const FILE_NOT_FOUND: u32 = 0x8007_0002;
/// `HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND)`
pub const PATH_NOT_FOUND: u32 = 0x8007_0003;
/// `E_INVALIDARG`: typically a monitor ID that no longer exists.
pub const E_INVALIDARG: u32 = 0x8007_0057;
/// `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)`
pub const NOT_FOUND: u32 = 0x8007_0490;
/// `RPC_E_DISCONNECTED`: Explorer restarted under us.
pub const RPC_E_DISCONNECTED: u32 = 0x8001_0108;
/// `CO_E_OBJNOTCONNECTED`
pub const CO_E_OBJNOTCONNECTED: u32 = 0x8004_01FD;
/// `HRESULT_FROM_WIN32(RPC_S_SERVER_UNAVAILABLE)`: Explorer is not running.
pub const RPC_SERVER_UNAVAILABLE: u32 = 0x8007_06BA;

/// What a failed call means for the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HrKind {
    /// The image file is missing.
    MissingFile,
    AccessDenied,
    /// The monitor ID is stale (display change mid-apply): re-enumerate and retry once.
    StaleMonitor,
    /// The COM object died (Explorer restarted): recreate it and retry once.
    Disconnected,
    Other,
}

impl HrKind {
    /// Worth one more attempt with fresh monitors and a fresh COM object.
    pub fn retryable(self) -> bool {
        matches!(self, HrKind::StaleMonitor | HrKind::Disconnected)
    }
}

pub fn classify(hr: i32) -> HrKind {
    match hr as u32 {
        FILE_NOT_FOUND | PATH_NOT_FOUND => HrKind::MissingFile,
        E_ACCESSDENIED => HrKind::AccessDenied,
        E_INVALIDARG | NOT_FOUND => HrKind::StaleMonitor,
        RPC_E_DISCONNECTED | CO_E_OBJNOTCONNECTED | RPC_SERVER_UNAVAILABLE => HrKind::Disconnected,
        _ => HrKind::Other,
    }
}

/// A short human description with the code, for errors and logs.
pub fn describe(hr: i32) -> String {
    let what = match classify(hr) {
        HrKind::MissingFile => "the image file is missing",
        HrKind::AccessDenied => "access denied",
        HrKind::StaleMonitor => "the monitor is no longer available",
        HrKind::Disconnected => "Windows Explorer is restarting or not running",
        HrKind::Other => "Windows refused",
    };
    format!("{what} (0x{:08X})", hr as u32)
}

/// A Windows path in a form two spellings of the same file share: the
/// `\\?\` prefix removed (and `\\?\UNC\` turned back into `\\`), forward
/// slashes turned into backslashes, and lower case (NTFS is case-insensitive).
pub fn normalize_path(p: &str) -> String {
    strip_verbatim(&p.replace('/', "\\")).to_lowercase()
}

/// `\\?\C:\x` → `C:\x` and `\\?\UNC\srv\x` → `\\srv\x` (Windows sometimes
/// reports the verbatim form).
pub fn strip_verbatim(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        p.to_owned()
    }
}

/// Whether two Windows paths name the same file, by spelling only.
pub fn same_path(a: &str, b: &str) -> bool {
    normalize_path(a) == normalize_path(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_known_codes() {
        let table = [
            (FILE_NOT_FOUND, HrKind::MissingFile),
            (PATH_NOT_FOUND, HrKind::MissingFile),
            (E_ACCESSDENIED, HrKind::AccessDenied),
            (E_INVALIDARG, HrKind::StaleMonitor),
            (NOT_FOUND, HrKind::StaleMonitor),
            (RPC_E_DISCONNECTED, HrKind::Disconnected),
            (CO_E_OBJNOTCONNECTED, HrKind::Disconnected),
            (RPC_SERVER_UNAVAILABLE, HrKind::Disconnected),
            (0x8000_4005, HrKind::Other), // E_FAIL
        ];
        for (code, kind) in table {
            assert_eq!(classify(code as i32), kind, "0x{code:08X}");
        }
        assert!(HrKind::StaleMonitor.retryable());
        assert!(HrKind::Disconnected.retryable());
        assert!(!HrKind::MissingFile.retryable());
        assert!(!HrKind::Other.retryable());
    }

    #[test]
    fn describes_with_the_code() {
        assert_eq!(
            describe(E_ACCESSDENIED as i32),
            "access denied (0x80070005)"
        );
        assert_eq!(
            describe(0x8000_4005_u32 as i32),
            "Windows refused (0x80004005)"
        );
    }

    #[test]
    fn normalises_paths() {
        let ours = r"C:\Users\Ann\AppData\Local\deep-field\renders\ab-1.png";
        assert!(same_path(
            ours,
            r"\\?\c:\users\ann\appdata\local\Deep-Field\renders\AB-1.png"
        ));
        assert!(same_path(
            ours,
            "C:/Users/Ann/AppData/Local/deep-field/renders/ab-1.png"
        ));
        assert!(!same_path(
            ours,
            r"C:\Windows\Web\Wallpaper\Windows\img0.jpg"
        ));
        assert_eq!(
            normalize_path(r"\\?\UNC\server\share\a.png"),
            r"\\server\share\a.png"
        );
        assert_eq!(strip_verbatim(r"\\?\C:\Pics\A.png"), r"C:\Pics\A.png");
        assert_eq!(strip_verbatim(r"C:\Pics\A.png"), r"C:\Pics\A.png");
    }
}
