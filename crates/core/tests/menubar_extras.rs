use azr_core::iconplate::{TINTS, TINT_CUSTOM};
use azr_core::settings::Settings;

#[test]
fn terminal_and_desktop_switcher_are_on_by_default() {
    let s = Settings::default();
    assert!(s.menubar_terminal);
    assert!(s.menubar_workspaces);
    assert_eq!(s.terminal.as_str(), "");
}

#[test]
fn custom_tint_and_menu_bar_buttons_survive_a_save() {
    let mut s = Settings::default();
    s.icon_tint = TINT_CUSTOM;
    s.icon_tint_rgb = [0x12, 0xAB, 0xEF];
    s.menubar_terminal = false;
    s.menubar_workspaces = false;
    s.menubar_bracket = true;
    s.terminal = azr_core::settings::ShortText::new(r#""C:\Tools\alacritty.exe" --title Azr"#);
    let back = Settings::parse(&s.serialize());
    assert_eq!(back.icon_tint, TINT_CUSTOM);
    assert_eq!(back.icon_tint_rgb, [0x12, 0xAB, 0xEF]);
    assert_eq!(back.tint(), [0x12, 0xAB, 0xEF]);
    assert!(!back.menubar_terminal);
    assert!(!back.menubar_workspaces);
    assert!(back.menubar_bracket);
    assert_eq!(back.terminal.as_str(), s.terminal.as_str());
}

#[test]
fn old_and_out_of_range_tints_still_load() {
    let s = Settings::parse("icon_tint=3\n");
    assert_eq!(s.tint(), TINTS[3]);
    let s = Settings::parse("icon_tint=99\nicon_tint_rgb=zzz\n");
    assert_eq!(s.icon_tint as usize, TINTS.len() - 1);
    assert_eq!(s.icon_tint_rgb, Settings::default().icon_tint_rgb);
}
