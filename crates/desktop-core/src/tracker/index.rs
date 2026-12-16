//! The matcher index: which games the running processes belong to (desktop.md § Matchers,
//! ADR 0015, ADR 0016).
//!
//! Built once from the matcher list, so that a poll is one pass over the processes with a few hash
//! lookups each (one per folder above a process path for `exe_folder`, plus a scan of the few
//! command-line matchers), not processes × matchers.
//!
//! **The most specific match wins.** For each process, an `exe_path` match comes first. If there is
//! none, the deepest `exe_folder` match comes next. Only a process with neither falls back to
//! `exe_name` and `cmdline_contains`. So a game's folder matcher does not take the processes of
//! another game with its own path matcher in the same folder, or with a folder below it, and two
//! copies of a game with one file name count separately.
//!
//! **Letter case.** The platform's rule ([`CaseRule::native`]) applies, except to names and paths
//! that come from a Wine drive-letter `argv[0]` on Linux: Wine ignores case, so those compare
//! without it.

use std::collections::{HashMap, HashSet};

use crate::ids::GameId;
use crate::model::MatcherKind;

use super::source::{Needs, ProcessInfo, wine_drive_path};

/// One process matcher (a `game_processes` row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matcher {
    pub game_id: GameId,
    pub kind: MatcherKind,
    pub value: String,
}

/// How executable names, paths and command lines compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseRule {
    /// Exact comparison (Linux).
    Sensitive,
    /// Unicode lower-case comparison (Windows, whose file systems ignore case).
    Insensitive,
}

impl CaseRule {
    /// The rule of the platform this is built for.
    #[must_use]
    pub const fn native() -> Self {
        if cfg!(windows) {
            Self::Insensitive
        } else {
            Self::Sensitive
        }
    }

    /// `s` folded under this rule. Uses `buf` to avoid an allocation per lookup.
    fn fold<'a>(self, s: &'a str, buf: &'a mut String) -> &'a str {
        match self {
            Self::Sensitive => s,
            Self::Insensitive => {
                buf.clear();
                if s.is_ascii() {
                    buf.push_str(s);
                    buf.make_ascii_lowercase();
                } else {
                    buf.extend(s.chars().flat_map(char::to_lowercase));
                }
                buf
            }
        }
    }

    fn fold_owned(self, s: &str) -> Box<str> {
        let mut buf = String::new();
        self.fold(s, &mut buf).into()
    }
}

/// Whose path separators apply. The index's [`CaseRule`] tells the platform: `Insensitive` is
/// Windows (in the app, and in tests that build a Windows index on Linux). The case rule of a map
/// does not: the Wine maps on Linux ignore case but keep Linux separators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Separators {
    /// `/` only.
    Unix,
    /// `\` and `/`.
    Windows,
}

impl Separators {
    const fn of(platform: CaseRule) -> Self {
        match platform {
            CaseRule::Sensitive => Self::Unix,
            CaseRule::Insensitive => Self::Windows,
        }
    }

    const fn is(self, c: char) -> bool {
        c == '/' || (c == '\\' && matches!(self, Self::Windows))
    }
}

/// A folder value as a key, folded by `fold`: without separators at the end, and on Windows with
/// `/` as `\`, as in the image paths the OS reports. `None` for a root, which would match every
/// process.
fn folder_key(value: &str, seps: Separators, fold: CaseRule) -> Option<Box<str>> {
    let value = match seps {
        Separators::Windows => value.replace('/', "\\"),
        Separators::Unix => value.to_owned(),
    };
    let trimmed = value.trim_end_matches(|c| seps.is(c));
    let is_root = trimmed.is_empty() || (trimmed.len() == 2 && trimmed.ends_with(':'));
    (!is_root).then(|| fold.fold_owned(trimmed))
}

/// Name, path and folder maps under one case rule.
#[derive(Debug, Clone, Default)]
struct Maps {
    by_name: HashMap<Box<str>, Vec<GameId>>,
    by_path: HashMap<Box<str>, Vec<GameId>>,
    by_folder: HashMap<Box<str>, Vec<GameId>>,
}

impl Maps {
    fn add(
        &mut self,
        kind: MatcherKind,
        value: &str,
        game: GameId,
        seps: Separators,
        case: CaseRule,
    ) {
        let map = match kind {
            MatcherKind::ExeName => &mut self.by_name,
            MatcherKind::ExePath => &mut self.by_path,
            MatcherKind::ExeFolder => &mut self.by_folder,
            MatcherKind::CmdlineContains => return,
        };
        let key = if kind == MatcherKind::ExeFolder {
            let Some(key) = folder_key(value, seps, case) else {
                return;
            };
            key
        } else {
            case.fold_owned(value)
        };
        add_game(map.entry(key).or_default(), game);
    }

    /// The games of the deepest folder that `path` (already folded) is in, with the length of that
    /// folder. The path itself is not a folder of itself.
    fn deepest_folder(&self, path: &str, seps: Separators) -> Option<(usize, &Vec<GameId>)> {
        if self.by_folder.is_empty() {
            return None;
        }
        path.char_indices()
            .rev()
            .filter(|(_, c)| seps.is(*c))
            .find_map(|(i, _)| self.by_folder.get(&path[..i]).map(|games| (i, games)))
    }
}

/// The index of all matchers.
#[derive(Debug, Clone)]
pub struct MatcherIndex {
    case: CaseRule,
    /// Under the platform's rule.
    native: Maps,
    /// Lower-cased, for names and paths from a Wine drive-letter `argv[0]`. Empty where the
    /// platform's rule already ignores case: `native` serves then.
    wine: Maps,
    by_cmdline: Vec<(Box<str>, GameId)>,
    games: HashSet<GameId>,
}

impl Default for MatcherIndex {
    fn default() -> Self {
        Self::new(&[], CaseRule::native())
    }
}

fn add_game(games: &mut Vec<GameId>, game: GameId) {
    if !games.contains(&game) {
        games.push(game);
    }
}

/// Reused buffers of one [`MatcherIndex::match_all`] call.
#[derive(Debug, Default)]
struct Scratch {
    buf: String,
    exact: Vec<GameId>,
    folder: Vec<GameId>,
}

impl MatcherIndex {
    /// Builds the index. Values are trimmed; a matcher with an empty value is ignored (an empty
    /// `cmdline_contains` would match every process), and so is an `exe_folder` that is a root.
    #[must_use]
    pub fn new(matchers: &[Matcher], case: CaseRule) -> Self {
        let mut index = Self {
            case,
            native: Maps::default(),
            wine: Maps::default(),
            by_cmdline: Vec::new(),
            games: HashSet::new(),
        };
        for m in matchers {
            let value = m.value.trim();
            if value.is_empty() {
                continue;
            }
            let seps = Separators::of(case);
            if m.kind == MatcherKind::ExeFolder && folder_key(value, seps, case).is_none() {
                continue;
            }
            match m.kind {
                MatcherKind::CmdlineContains => {
                    let key = case.fold_owned(value);
                    if !index
                        .by_cmdline
                        .iter()
                        .any(|(v, g)| *v == key && *g == m.game_id)
                    {
                        index.by_cmdline.push((key, m.game_id));
                    }
                }
                kind => {
                    index.native.add(kind, value, m.game_id, seps, case);
                    if case == CaseRule::Sensitive {
                        index
                            .wine
                            .add(kind, value, m.game_id, seps, CaseRule::Insensitive);
                    }
                }
            }
            index.games.insert(m.game_id);
        }
        index
    }

    /// True while at least one `cmdline_contains` matcher exists: snapshots then need command
    /// lines.
    #[must_use]
    pub fn needs_cmdline(&self) -> bool {
        !self.by_cmdline.is_empty()
    }

    /// True while at least one `exe_path` or `exe_folder` matcher exists: snapshots then need the
    /// Linux paths of Wine processes.
    #[must_use]
    pub fn needs_paths(&self) -> bool {
        !self.native.by_path.is_empty() || !self.native.by_folder.is_empty()
    }

    /// What snapshots must include for these matchers.
    #[must_use]
    pub fn needs(&self) -> Needs {
        Needs {
            cmdline: self.needs_cmdline(),
            paths: self.needs_paths(),
        }
    }

    /// True when no matcher can match anything: the tracker then skips the snapshot.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.games.is_empty()
    }

    /// Every game that has at least one usable matcher.
    #[must_use]
    pub fn games(&self) -> &HashSet<GameId> {
        &self.games
    }

    #[must_use]
    pub fn case_rule(&self) -> CaseRule {
        self.case
    }

    /// The maps and the rule for a name or path; `wine` if it comes from a Wine drive-letter
    /// `argv[0]`.
    fn maps(&self, wine: bool) -> (&Maps, CaseRule) {
        if wine && self.case == CaseRule::Sensitive {
            (&self.wine, CaseRule::Insensitive)
        } else {
            (&self.native, self.case)
        }
    }

    /// The games that the processes belong to. One pass over `processes`.
    #[must_use]
    pub fn match_all(&self, processes: &[ProcessInfo]) -> HashSet<GameId> {
        let mut out = HashSet::new();
        let mut scratch = Scratch::default();
        for p in processes {
            self.match_process(p, &mut scratch, &mut out);
        }
        out
    }

    fn match_process(&self, p: &ProcessInfo, scratch: &mut Scratch, out: &mut HashSet<GameId>) {
        let Scratch { buf, exact, folder } = scratch;
        let wine = p.argv0.as_deref().and_then(wine_drive_path).is_some();

        if self.needs_paths() {
            exact.clear();
            folder.clear();
            let mut folder_len = 0;
            // The image path under the platform's rule, and the path from argv[0] (Linux).
            let paths = [
                (p.exe_path.as_deref(), false),
                (p.argv0_path.as_deref(), wine),
            ];
            for (path, from_wine) in paths {
                let Some(path) = path else {
                    continue;
                };
                let (maps, case) = self.maps(from_wine);
                let key = case.fold(path, buf);
                if let Some(games) = maps.by_path.get(key) {
                    exact.extend(games.iter().copied());
                }
                if let Some((len, games)) = maps.deepest_folder(key, Separators::of(self.case)) {
                    if len > folder_len {
                        folder_len = len;
                        folder.clear();
                    }
                    if len == folder_len {
                        folder.extend(games.iter().copied());
                    }
                }
            }
            if !exact.is_empty() {
                out.extend(exact.iter().copied());
                return;
            }
            if !folder.is_empty() {
                out.extend(folder.iter().copied());
                return;
            }
        }

        // `exe_name` matches the executable's file name and the file name of `argv[0]`
        // (Proton/Wine: the exe is the loader, argv[0] is `...\Game.exe`).
        if !self.native.by_name.is_empty() {
            if let Some(name) = p.exe_name.as_deref() {
                let (maps, case) = self.maps(false);
                if let Some(games) = maps.by_name.get(case.fold(name, buf)) {
                    out.extend(games.iter().copied());
                }
            }
            if let Some(name) = p.argv0_name.as_deref()
                && (wine || p.exe_name.as_deref() != Some(name))
            {
                let (maps, case) = self.maps(wine);
                if let Some(games) = maps.by_name.get(case.fold(name, buf)) {
                    out.extend(games.iter().copied());
                }
            }
        }
        if !self.by_cmdline.is_empty()
            && let Some(cmdline) = p.cmdline.as_deref()
        {
            let cmdline = self.case.fold(cmdline, buf);
            for (needle, game) in &self.by_cmdline {
                if cmdline.contains(needle.as_ref()) {
                    out.insert(*game);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(game: GameId, kind: MatcherKind, value: &str) -> Matcher {
        Matcher {
            game_id: game,
            kind,
            value: value.into(),
        }
    }

    fn set(games: &[GameId]) -> HashSet<GameId> {
        games.iter().copied().collect()
    }

    #[test]
    fn exe_name_is_case_insensitive_on_windows_and_sensitive_on_linux() {
        let g = GameId::generate();
        let matchers = [m(g, MatcherKind::ExeName, "Game.exe")];
        let procs = [ProcessInfo::new(1, 1).with_exe(r"C:\Games\GAME.EXE")];

        let windows = MatcherIndex::new(&matchers, CaseRule::Insensitive);
        assert_eq!(windows.match_all(&procs), set(&[g]));

        let linux = MatcherIndex::new(&matchers, CaseRule::Sensitive);
        assert!(linux.match_all(&procs).is_empty());
        let exact = [ProcessInfo::new(1, 1).with_exe("/games/Game.exe")];
        assert_eq!(linux.match_all(&exact), set(&[g]));
    }

    #[test]
    fn non_ascii_names_fold_too() {
        let g = GameId::generate();
        let index = MatcherIndex::new(
            &[m(g, MatcherKind::ExeName, "ÉLITE.exe")],
            CaseRule::Insensitive,
        );
        let procs = [ProcessInfo::new(1, 1).with_exe(r"C:\élite.EXE")];
        assert_eq!(index.match_all(&procs), set(&[g]));
    }

    #[test]
    fn exe_path_matches_the_full_path_with_the_case_rule() {
        let g = GameId::generate();
        let matchers = [m(g, MatcherKind::ExePath, r"C:\Games\Foo\Foo.exe")];
        let procs = [
            ProcessInfo::new(1, 1).with_exe(r"c:\games\foo\foo.exe"),
            ProcessInfo::new(2, 1).with_exe(r"D:\Other\Foo.exe"),
        ];
        let windows = MatcherIndex::new(&matchers, CaseRule::Insensitive);
        assert_eq!(windows.match_all(&procs), set(&[g]));
        let linux = MatcherIndex::new(&matchers, CaseRule::Sensitive);
        assert!(linux.match_all(&procs).is_empty());

        // A path matcher does not match by file name alone.
        let linux_game = MatcherIndex::new(
            &[m(g, MatcherKind::ExePath, "/opt/foo/foo")],
            CaseRule::Sensitive,
        );
        assert!(
            linux_game
                .match_all(&[ProcessInfo::new(1, 1).with_exe("/usr/bin/foo")])
                .is_empty()
        );
        assert_eq!(
            linux_game.match_all(&[ProcessInfo::new(1, 1).with_exe("/opt/foo/foo")]),
            set(&[g])
        );
    }

    #[test]
    fn proton_argv0_with_a_windows_path_matches_exe_name() {
        let g = GameId::generate();
        let index = MatcherIndex::new(
            &[m(g, MatcherKind::ExeName, "Game.exe")],
            CaseRule::Sensitive,
        );
        for argv0 in [
            r"Z:\home\me\.local\share\Steam\steamapps\common\Foo\Game.exe",
            r"C:\Program Files\Foo\Game.exe",
        ] {
            let proton = ProcessInfo::new(1, 1)
                .with_exe(
                    "/home/me/.steam/steam/steamapps/common/Proton 9.0/files/bin/wine64-preloader",
                )
                .with_argv0(argv0);
            assert_eq!(index.match_all(&[proton]), set(&[g]), "{argv0}");
        }
    }

    #[test]
    fn cmdline_contains_matches_only_when_the_cmdline_is_present() {
        let g = GameId::generate();
        let matchers = [m(g, MatcherKind::CmdlineContains, "minecraft.jar")];
        let index = MatcherIndex::new(&matchers, CaseRule::Sensitive);
        assert!(index.needs_cmdline());
        let java = ProcessInfo::new(1, 1).with_exe("/usr/bin/java");
        assert!(index.match_all(std::slice::from_ref(&java)).is_empty());
        let java = java.with_cmdline("/usr/bin/java -Xmx4G -jar /home/me/minecraft.jar");
        assert_eq!(index.match_all(&[java]), set(&[g]));

        let windows = MatcherIndex::new(&matchers, CaseRule::Insensitive);
        let java = ProcessInfo::new(1, 1).with_cmdline(r"javaw.exe -jar C:\MC\Minecraft.JAR");
        assert_eq!(windows.match_all(&[java]), set(&[g]));
    }

    #[test]
    fn several_games_several_processes_and_shared_names() {
        let a = GameId::generate();
        let b = GameId::generate();
        let c = GameId::generate();
        let index = MatcherIndex::new(
            &[
                m(a, MatcherKind::ExeName, "a.exe"),
                m(a, MatcherKind::ExeName, "a-helper.exe"),
                m(b, MatcherKind::ExeName, "b.exe"),
                // Two games that share an executable name both match.
                m(c, MatcherKind::ExeName, "b.exe"),
            ],
            CaseRule::Sensitive,
        );
        let procs = [
            ProcessInfo::new(1, 1).with_exe("/x/a.exe"),
            ProcessInfo::new(2, 1).with_exe("/x/a-helper.exe"),
            ProcessInfo::new(3, 1).with_exe("/x/b.exe"),
            ProcessInfo::new(4, 1).with_exe("/x/other"),
        ];
        assert_eq!(index.match_all(&procs), set(&[a, b, c]));
        assert!(!index.needs_cmdline());
    }

    #[test]
    fn empty_values_are_ignored_and_values_are_trimmed() {
        let g = GameId::generate();
        let index = MatcherIndex::new(
            &[
                m(g, MatcherKind::CmdlineContains, "  "),
                m(g, MatcherKind::ExeName, ""),
            ],
            CaseRule::Sensitive,
        );
        assert!(index.is_empty());
        assert!(!index.needs_cmdline());

        let index = MatcherIndex::new(&[m(g, MatcherKind::ExeName, " game ")], CaseRule::Sensitive);
        assert_eq!(
            index.match_all(&[ProcessInfo::new(1, 1).with_exe("/g/game")]),
            set(&[g])
        );
    }

    #[test]
    fn a_process_without_readable_details_matches_nothing() {
        let g = GameId::generate();
        let index = MatcherIndex::new(&[m(g, MatcherKind::ExeName, "game")], CaseRule::Sensitive);
        assert!(index.match_all(&[ProcessInfo::new(1, 1)]).is_empty());
    }

    /// A Wine game as the production source reports it on Linux (ADR 0015).
    fn wine(pid: u32, argv0: &str, linux: &str) -> ProcessInfo {
        ProcessInfo::new(pid, 1)
            .with_exe("/usr/lib/wine/x86_64-unix/wine-preloader")
            .with_argv0(argv0)
            .with_argv0_path(linux)
    }

    #[test]
    fn exe_folder_matches_the_folder_and_below_but_not_beside() {
        let g = GameId::generate();
        let index = MatcherIndex::new(
            &[m(g, MatcherKind::ExeFolder, "/games/Cyberpunk 2077/")],
            CaseRule::Sensitive,
        );
        assert!(index.needs_paths());
        assert!(index.needs().paths);
        for inside in [
            "/games/Cyberpunk 2077/REDprelauncher.exe",
            "/games/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe",
        ] {
            let p = ProcessInfo::new(1, 1).with_exe(inside);
            assert_eq!(index.match_all(&[p]), set(&[g]), "{inside}");
        }
        for outside in [
            "/games/Cyberpunk 2077",
            "/games/Cyberpunk 2077 GOTY/x.exe",
            "/games/other/x.exe",
            "/games/cyberpunk 2077/x.exe",
        ] {
            let p = ProcessInfo::new(1, 1).with_exe(outside);
            assert!(index.match_all(&[p]).is_empty(), "{outside}");
        }
    }

    #[test]
    fn exe_folder_on_windows_ignores_case_and_slash_kind() {
        let g = GameId::generate();
        let index = MatcherIndex::new(
            &[m(g, MatcherKind::ExeFolder, "C:/Games/Foo")],
            CaseRule::Insensitive,
        );
        let p =
            ProcessInfo::new(1, 1).with_exe(r"c:\games\foo\Binaries\Win64\Foo-Win64-Shipping.exe");
        assert_eq!(index.match_all(&[p]), set(&[g]));
    }

    #[test]
    fn a_root_folder_matcher_is_ignored() {
        let g = GameId::generate();
        for (value, case) in [("/", CaseRule::Sensitive), (r"C:\", CaseRule::Insensitive)] {
            let index = MatcherIndex::new(&[m(g, MatcherKind::ExeFolder, value)], case);
            assert!(index.is_empty(), "{value}");
        }
    }

    #[test]
    fn wine_games_match_by_folder_and_path_through_their_converted_argv0() {
        // Cases 2 to 7 of docs/proton-wine-investigation.md: the exe is the Wine loader, so only
        // the path from argv[0] can match.
        let g = GameId::generate();
        let h = GameId::generate();
        let index = MatcherIndex::new(
            &[
                m(g, MatcherKind::ExeFolder, "/mnt/data/Games/Cyberpunk 2077"),
                m(
                    h,
                    MatcherKind::ExePath,
                    "/pfx/drive_c/Program Files (x86)/EA GAMES/NFSU2/SPEED2.EXE",
                ),
            ],
            CaseRule::Sensitive,
        );
        let cyberpunk = wine(
            1,
            r"S:\Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
            "/mnt/data/Games/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe",
        );
        let nfsu2 = wine(
            2,
            r"C:\Program Files (x86)\EA GAMES\NFSU2\SPEED2.EXE",
            "/pfx/drive_c/Program Files (x86)/EA GAMES/NFSU2/SPEED2.EXE",
        );
        assert_eq!(index.match_all(&[cyberpunk]), set(&[g]));
        assert_eq!(index.match_all(&[nfsu2]), set(&[h]));
    }

    #[test]
    fn names_and_paths_from_wine_ignore_case_on_linux() {
        let g = GameId::generate();
        let index = MatcherIndex::new(
            &[
                m(g, MatcherKind::ExeName, "SPEED2.EXE"),
                m(g, MatcherKind::ExeFolder, "/pfx/drive_c/Games/NFSU2"),
            ],
            CaseRule::Sensitive,
        );
        // Wine ignores case: the argv[0] can differ in case from the file on disk.
        let by_folder = wine(
            1,
            r"C:\games\nfsu2\speed2.exe",
            "/pfx/drive_c/games/nfsu2/speed2.exe",
        );
        assert_eq!(index.match_all(&[by_folder]), set(&[g]));
        let by_name = ProcessInfo::new(2, 1)
            .with_exe("/usr/lib/wine/x86_64-unix/wine-preloader")
            .with_argv0(r"C:\Games\NFSU2\speed2.exe");
        assert_eq!(index.match_all(&[by_name]), set(&[g]));
        // A native Linux process keeps the exact rule.
        let native = ProcessInfo::new(3, 1).with_exe("/opt/speed2.exe");
        assert!(index.match_all(&[native]).is_empty());
    }

    #[test]
    fn copies_with_one_file_name_count_separately() {
        // Case 6: three Heroic games named SPEED2.EXE in different folders. Each has the default
        // exe_name and exe_folder matchers; the folder match wins over the shared name.
        let [orig, modded, test] = [GameId::generate(), GameId::generate(), GameId::generate()];
        let mut matchers = Vec::new();
        for (g, folder) in [
            (orig, "/w/NFSU2/drive_c/EA GAMES/NFSU2"),
            (modded, "/g/NFSU2 modded"),
            (test, "/w/NFSU2ModTest/drive_c/EA GAMES/NFSU2"),
        ] {
            matchers.push(m(g, MatcherKind::ExeName, "SPEED2.EXE"));
            matchers.push(m(g, MatcherKind::ExeFolder, folder));
        }
        let index = MatcherIndex::new(&matchers, CaseRule::Sensitive);
        let modded_run = wine(
            1,
            r"Z:\g\NFSU2 modded\SPEED2.EXE",
            "/g/NFSU2 modded/SPEED2.EXE",
        );
        assert_eq!(index.match_all(&[modded_run]), set(&[modded]));
        // Without a readable path, the name still matches, for all three.
        let no_path = ProcessInfo::new(2, 1).with_argv0("SPEED2.EXE");
        assert_eq!(index.match_all(&[no_path]), set(&[orig, modded, test]));
    }

    #[test]
    fn the_most_specific_match_wins() {
        // ADR 0016: exe_path beats exe_folder, a deeper folder beats a shallower one, and a path
        // or folder match beats exe_name and cmdline_contains.
        let [launcher, game, tools, other] = [
            GameId::generate(),
            GameId::generate(),
            GameId::generate(),
            GameId::generate(),
        ];
        let index = MatcherIndex::new(
            &[
                m(launcher, MatcherKind::ExeFolder, "/g/Foo"),
                m(game, MatcherKind::ExePath, "/g/Foo/Foo MP.exe"),
                m(tools, MatcherKind::ExeFolder, "/g/Foo/tools"),
                m(other, MatcherKind::ExeName, "Foo.exe"),
                m(other, MatcherKind::CmdlineContains, "Foo"),
            ],
            CaseRule::Sensitive,
        );
        let at = |path: &str| {
            ProcessInfo::new(1, 1)
                .with_exe(path)
                .with_cmdline(&format!("{path} -x"))
        };
        assert_eq!(index.match_all(&[at("/g/Foo/Foo MP.exe")]), set(&[game]));
        assert_eq!(index.match_all(&[at("/g/Foo/tools/editor")]), set(&[tools]));
        assert_eq!(index.match_all(&[at("/g/Foo/Foo.exe")]), set(&[launcher]));
        assert_eq!(index.match_all(&[at("/elsewhere/Foo.exe")]), set(&[other]));
        // Each process on its own: one snapshot can hold several games.
        assert_eq!(
            index.match_all(&[at("/g/Foo/Foo MP.exe"), at("/elsewhere/Foo.exe")]),
            set(&[game, other])
        );
    }

    #[test]
    fn two_games_with_the_same_folder_both_count() {
        let a = GameId::generate();
        let b = GameId::generate();
        let index = MatcherIndex::new(
            &[
                m(a, MatcherKind::ExeFolder, "/g/Foo"),
                m(b, MatcherKind::ExeFolder, "/g/Foo/"),
            ],
            CaseRule::Sensitive,
        );
        let p = ProcessInfo::new(1, 1).with_exe("/g/Foo/x");
        assert_eq!(index.match_all(&[p]), set(&[a, b]));
    }
}
