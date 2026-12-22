pub(crate) fn secure_desktop_active() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::StationsAndDesktops::{
            CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS,
            UOI_NAME,
        };

        let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
        if desktop.is_null() {
            return true;
        }
        let mut name = [0u16; 64];
        let mut needed = 0u32;
        let ok = unsafe {
            GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                (name.len() * std::mem::size_of::<u16>()) as u32,
                &mut needed,
            )
        };
        unsafe {
            CloseDesktop(desktop);
        }
        if ok == 0 {
            return true;
        }
        let length = name.iter().position(|ch| *ch == 0).unwrap_or(name.len());
        let desktop_name = String::from_utf16_lossy(&name[..length]);
        !desktop_name.eq_ignore_ascii_case("Default")
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}
