fn main() {
    slint_build::compile("ui/app.slint").expect("cannot compile the user interface");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../packaging/rustle.ico")
            .set("ProductName", "Rustle")
            .set("FileDescription", "Rustle")
            .compile()
            .expect("cannot embed the Windows icon");
    }
}
