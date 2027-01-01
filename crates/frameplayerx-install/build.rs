//! Gives the Windows program its name and version, without which SignPath
//! doesn't sign it (`packaging/signpath/programs.xml`).

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let mut resources = winresource::WindowsResource::new();
        resources
            .set("ProductName", "FramePlayerX")
            .set("FileDescription", "FramePlayerX headset installer");
        if let Err(e) = resources.compile() {
            println!("cargo:warning=no version details: {e}");
        }
    }
}
