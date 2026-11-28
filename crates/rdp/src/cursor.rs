//! Host cursor shape probing.

use crate::protocol::CursorImage;

#[derive(Debug, Clone)]
pub struct CursorShape {
    pub serial: u64,
    pub cursor: Option<String>,
    pub image: Option<CursorImage>,
}

#[cfg(windows)]
pub fn current() -> Option<CursorShape> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorInfo, LoadCursorW, CURSORINFO, CURSOR_SHOWING, IDC_APPSTARTING, IDC_ARROW,
        IDC_CROSS, IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
        IDC_SIZENWSE, IDC_SIZEWE, IDC_UPARROW, IDC_WAIT,
    };

    let mut info: CURSORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
    if unsafe { GetCursorInfo(&mut info) } == 0 || info.flags & CURSOR_SHOWING == 0 {
        return None;
    }
    let cursor = info.hCursor;
    if cursor.is_null() {
        return None;
    }
    let standard = |id| unsafe { LoadCursorW(std::ptr::null_mut(), id) } == cursor;
    let css = if standard(IDC_ARROW) {
        "default"
    } else if standard(IDC_IBEAM) {
        "text"
    } else if standard(IDC_WAIT) {
        "wait"
    } else if standard(IDC_CROSS) {
        "crosshair"
    } else if standard(IDC_UPARROW) {
        "default"
    } else if standard(IDC_SIZENWSE) {
        "nwse-resize"
    } else if standard(IDC_SIZENESW) {
        "nesw-resize"
    } else if standard(IDC_SIZEWE) {
        "ew-resize"
    } else if standard(IDC_SIZENS) {
        "ns-resize"
    } else if standard(IDC_SIZEALL) {
        "move"
    } else if standard(IDC_NO) {
        "not-allowed"
    } else if standard(IDC_HAND) {
        "pointer"
    } else if standard(IDC_APPSTARTING) {
        "progress"
    } else if standard(IDC_HELP) {
        "help"
    } else {
        return Some(CursorShape {
            serial: cursor as usize as u64,
            cursor: Some("default".to_owned()),
            image: None,
        });
    };
    Some(CursorShape {
        serial: cursor as usize as u64,
        cursor: Some(css.to_owned()),
        image: None,
    })
}

#[cfg(target_os = "linux")]
pub fn current() -> Option<CursorShape> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use x11rb::protocol::xfixes::ConnectionExt as _;

    let (connection, _) = x11rb::connect(None).ok()?;
    let reply = connection.xfixes_get_cursor_image().ok()?.reply().ok()?;
    let width = u32::from(reply.width);
    let height = u32::from(reply.height);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return None;
    }
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for pixel in &reply.cursor_image {
        // XFixes returns ARGB in native byte order (u32).
        let value = *pixel;
        let alpha = ((value >> 24) & 0xff) as u8;
        let red = ((value >> 16) & 0xff) as u8;
        let green = ((value >> 8) & 0xff) as u8;
        let blue = (value & 0xff) as u8;
        rgba.extend_from_slice(&[red, green, blue, alpha]);
    }
    Some(CursorShape {
        serial: u64::from(reply.cursor_serial),
        cursor: None,
        image: Some(CursorImage {
            width,
            height,
            hotspot_x: i32::from(reply.xhot),
            hotspot_y: i32::from(reply.yhot),
            rgba: B64.encode(rgba),
        }),
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn current() -> Option<CursorShape> {
    None
}
