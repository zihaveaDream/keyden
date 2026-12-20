fn main() {
    // DPI 清单由 GPUI 的 Windows 后端提供，此处仅链接图标和版本。
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=keyden.rc");
        println!("cargo:rerun-if-changed=icon.ico");
        let defines = [
            format!("KEYDEN_MAJOR={}", env!("CARGO_PKG_VERSION_MAJOR")),
            format!("KEYDEN_MINOR={}", env!("CARGO_PKG_VERSION_MINOR")),
            format!("KEYDEN_PATCH={}", env!("CARGO_PKG_VERSION_PATCH")),
        ];
        embed_resource::compile("keyden.rc", defines.as_slice())
            .manifest_required()
            .expect("编译 keyden Windows 资源失败");
    }
}
