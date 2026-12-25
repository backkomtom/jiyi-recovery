use std::path::{Component, Path};

// Both the requester and the installed helper enforce the same narrow scope.
pub fn eligible(path: &Path) -> bool {
    let suffix = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    ["/home", "/media", "/mnt", "/run/media"]
        .iter()
        .any(|base| path.starts_with(base))
        && path
            .components()
            .all(|p| matches!(p, Component::RootDir | Component::Normal(_)))
        && matches!(
            suffix.as_str(),
            "img" | "raw" | "dd" | "bin" | "iso" | "vhd" | "vhdx" | "vdi" | "vmdk"
        )
}
