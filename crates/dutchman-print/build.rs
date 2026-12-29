//! On Windows, puts the icon and the names that Explorer and Task Manager show into the programs.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        const ICON: &str = "../../assets/icon/DutchmanPrint.ico";
        println!("cargo:rerun-if-changed={ICON}");
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon(ICON)
            .set("ProductName", "Dutchman Print")
            .set("FileDescription", "Dutchman Print")
            .set("CompanyName", "Dutchman CAD");
        for program in ["dutchman-print", "dutchman-print-app"] {
            resource.compile_for(program)?;
        }
    }
    Ok(())
}
