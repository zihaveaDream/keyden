#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;

#[cfg(windows)]
mod platform {
    pub mod windows {
        pub mod accelerator;
        pub mod autostart;
        pub mod files;
        pub mod hotkey;
        pub mod instance;
        pub mod material;
        pub mod message;
        pub mod panel;
        pub mod placement;
        pub mod qr_export;
        pub mod system;
        pub mod tray;
    }
}
mod services {
    pub mod accounts;
    #[cfg(windows)]
    pub mod cloud;
    pub mod codes;
    pub mod data;
    pub mod draft;
    pub mod preferences;
    #[cfg(windows)]
    pub mod scan;
    pub mod sync;
    pub mod sync_queue;
    pub mod update;
    pub mod vault;
}
mod ui {
    #[cfg(windows)]
    pub mod add;
    pub mod controls {
        #[cfg(windows)]
        pub mod input;
        #[cfg(windows)]
        pub mod paste;
        pub mod selection;
    }
    #[cfg(windows)]
    pub mod edit;
    #[cfg(windows)]
    pub mod overlays;
    #[cfg(windows)]
    pub mod panel;
    #[cfg(windows)]
    pub mod scrollbar;
    #[cfg(windows)]
    pub mod settings {
        pub mod data;
        pub mod general;
        pub mod page;
        pub mod sync;
    }
    pub mod theme;
    #[cfg(windows)]
    pub mod token_row;
}

// 非 Windows 平台不启动界面，直接报错退出
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    app::run();
}
