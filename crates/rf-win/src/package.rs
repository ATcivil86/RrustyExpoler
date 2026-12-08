//! Whether this process runs from an MSIX package: the Microsoft Store edition (notes/design/2026-12-08-store-edition.md). Such a
//! copy is updated by the Store, not by Velopack, and its writes to the user's registry go to a private copy unless the manifest
//! leaves a key out of that.

use std::sync::OnceLock;

// kernel32 has had this since Windows 8, like `dock::iconload`'s package calls: the `windows` crate feature that wraps it is not
// enabled here. It only reads.
unsafe extern "system" {
    fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> i32;
}

/// The package's full name ("Publisher.App_1.2.0.0_x64__hash"), or None for a copy that is not packaged (Velopack, portable, a
/// build), where Windows answers APPMODEL_ERROR_NO_PACKAGE.
pub fn full_name() -> Option<String> {
    let mut len = 0u32;
    // ERROR_INSUFFICIENT_BUFFER with the length when packaged
    if unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) } != 122 || len == 0 || len > 1024 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { GetCurrentPackageFullName(&mut len, buf.as_mut_ptr()) } != 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]))
}

/// [`full_name`] is some: asked once, a process does not change package.
pub fn is_packaged() -> bool {
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(|| full_name().is_some())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_run_is_not_packaged() {
        assert_eq!(super::full_name(), None);
        assert!(!super::is_packaged());
    }
}
