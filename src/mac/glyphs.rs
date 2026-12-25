//! The symbols the macOS windows use, drawn in the weight and proportions of SF Symbols.

use rune::Icon;

macro_rules! glyph {
    ($name:ident, $view:literal, $body:literal) => {
        pub static $name: Icon = Icon { name: concat!("mac-", stringify!($name)), view: $view, body: $body };
    };
}

// The sidebar's.
glyph!(GEAR, 16.0, r#"<g fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"><path d="M2.4 5h5.2M11.4 5h2.2M2.4 11h2.2M8.4 11h5.2"/><circle cx="9.5" cy="5" r="1.9"/><circle cx="6.5" cy="11" r="1.9"/></g>"#);
glyph!(APPEARANCE, 16.0, r#"<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.25"/><path d="M8 2.4a5.6 5.6 0 0 1 0 11.2z" fill="currentColor"/>"#);
glyph!(APPS, 16.0, r#"<g fill="none" stroke="currentColor" stroke-width="1.25"><rect x="2.5" y="2.5" width="4.4" height="4.4" rx="1.3"/><rect x="9.1" y="2.5" width="4.4" height="4.4" rx="1.3"/><rect x="2.5" y="9.1" width="4.4" height="4.4" rx="1.3"/><rect x="9.1" y="9.1" width="4.4" height="4.4" rx="1.3"/></g>"#);
glyph!(SETUPS, 16.0, r#"<g fill="none" stroke="currentColor" stroke-width="1.25"><rect x="2.1" y="3.1" width="11.8" height="9.8" rx="2"/><path d="M8.2 3.1v9.8M8.2 8h5.7"/></g>"#);
glyph!(COMMAND, 16.0, r#"<path fill="none" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" d="M5.9 5.9h4.2v4.2H5.9zM5.9 5.9H4.3a1.6 1.6 0 1 1 1.6-1.6zM10.1 5.9V4.3a1.6 1.6 0 1 1 1.6 1.6zM10.1 10.1h1.6a1.6 1.6 0 1 1-1.6 1.6zM5.9 10.1v1.6a1.6 1.6 0 1 1-1.6-1.6z"/>"#);

// Controls.
glyph!(CHEVRON_RIGHT, 12.0, r#"<path d="M4.4 2.6L7.9 6L4.4 9.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#);
glyph!(PLUS, 12.0, r#"<path d="M6 2V10M2 6H10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#);
glyph!(MINUS, 12.0, r#"<path d="M2 6H10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#);
glyph!(CHECK, 12.0, r#"<path d="M2.5 6.4L4.9 8.9L9.6 3.4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#);
glyph!(SEARCH, 16.0, r#"<circle cx="6.8" cy="6.8" r="4.6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M10.3 10.3L14 14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#);
// The accessibility figure in its circle, as System Settings shows it.
glyph!(PERSON, 20.0, r#"<circle cx="10" cy="10" r="7.6" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="10" cy="6.1" r="1.25" fill="currentColor"/><path d="M5.9 8.3L8.7 9.1V11.3L7.4 14.7M14.1 8.3L11.3 9.1V11.3L12.6 14.7M8.7 11.4H11.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#);
// The folder with a gear macOS 27 shows for the same permission.
glyph!(CONTROL, 20.0, r#"<path d="M2.6 6.2A1.9 1.9 0 0 1 4.5 4.3H7.4L9.2 6.1H15.5A1.9 1.9 0 0 1 17.4 8V9.4M2.6 6.2V13.8A1.9 1.9 0 0 0 4.5 15.7H9.6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/><circle cx="14.4" cy="14" r="2.1" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M14.4 10.5V11.2M14.4 16.8V17.5M10.9 14H11.6M17.2 14H17.9M11.9 11.5L12.4 12M16.4 16L16.9 16.5M16.9 11.5L16.4 12M12.4 16L11.9 16.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#);
