//! The matcher index: which games the running processes belong to (desktop.md § Process source).
//!
//! Built once from the matcher list, so that a poll is one pass over the processes with two hash
//! lookups each (plus a scan of the few command-line matchers), not processes × matchers.

use std::collections::{HashMap, HashSet};

use crate::ids::GameId;
use crate::model::MatcherKind;

use super::source::ProcessInfo;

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

/// The index of all matchers.
#[derive(Debug, Clone)]
pub struct MatcherIndex {
    case: CaseRule,
    by_name: HashMap<Box<str>, Vec<GameId>>,
    by_path: HashMap<Box<str>, Vec<GameId>>,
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

impl MatcherIndex {
    /// Builds the index. Values are trimmed; a matcher with an empty value is ignored (an empty
    /// `cmdline_contains` would match every process).
    #[must_use]
    pub fn new(matchers: &[Matcher], case: CaseRule) -> Self {
        let mut index = Self {
            case,
            by_name: HashMap::new(),
            by_path: HashMap::new(),
            by_cmdline: Vec::new(),
            games: HashSet::new(),
        };
        for m in matchers {
            let value = m.value.trim();
            if value.is_empty() {
                continue;
            }
            let key = case.fold_owned(value);
            match m.kind {
                MatcherKind::ExeName => add_game(index.by_name.entry(key).or_default(), m.game_id),
                MatcherKind::ExePath => add_game(index.by_path.entry(key).or_default(), m.game_id),
                MatcherKind::CmdlineContains => {
                    if !index
                        .by_cmdline
                        .iter()
                        .any(|(v, g)| *v == key && *g == m.game_id)
                    {
                        index.by_cmdline.push((key, m.game_id));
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

    /// The games that the processes belong to. One pass over `processes`.
    #[must_use]
    pub fn match_all(&self, processes: &[ProcessInfo]) -> HashSet<GameId> {
        let mut out = HashSet::new();
        let mut buf = String::new();
        for p in processes {
            self.match_process(p, &mut buf, &mut out);
        }
        out
    }

    fn match_process(&self, p: &ProcessInfo, buf: &mut String, out: &mut HashSet<GameId>) {
        let mut add = |games: Option<&Vec<GameId>>| {
            if let Some(games) = games {
                out.extend(games.iter().copied());
            }
        };
        if !self.by_name.is_empty() {
            // `exe_name` matches the executable's file name and the file name of `argv[0]`
            // (Proton/Wine: the exe is the loader, argv[0] is `...\Game.exe`).
            if let Some(name) = p.exe_name.as_deref() {
                add(self.by_name.get(self.case.fold(name, buf)));
            }
            if let Some(name) = p.argv0_name.as_deref()
                && p.exe_name.as_deref() != Some(name)
            {
                add(self.by_name.get(self.case.fold(name, buf)));
            }
        }
        if !self.by_path.is_empty()
            && let Some(path) = p.exe_path.as_deref()
        {
            add(self.by_path.get(self.case.fold(path, buf)));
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
}
