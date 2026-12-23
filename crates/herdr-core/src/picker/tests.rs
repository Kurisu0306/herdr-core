use super::*;

fn item(value: &str, rest: &str, parent: Option<&str>) -> Item {
    Item {
        value: value.into(),
        mark: "o".into(),
        head: value.into(),
        rest: rest.into(),
        parent: parent.map(Into::into),
        search: vec![value.into(), rest.into()],
        ..Default::default()
    }
}

#[test]
fn a_narrow_screen_shows_the_short_form_and_keeps_the_status() {
    let mut it = item("t1", "a-long-name  pi  some-folder  done", None);
    (it.short, it.tail) = ("herdr-core / review".into(), "done".into());
    let rows = layout(std::slice::from_ref(&it), &[0], None);
    assert_eq!(draw(std::slice::from_ref(&it), &rows, "", 80), ["o t1  a-long-name  pi  some-folder  done"]);
    let narrow = draw(std::slice::from_ref(&it), &rows, "", 24).remove(0);
    assert_eq!(width(&narrow), 24, "{narrow}");
    assert!(
        narrow.starts_with("o t1  herdr-core") && narrow.contains('\u{2026}') && narrow.ends_with("  done"),
        "{narrow}"
    );
}

#[test]
fn a_narrow_screen_lines_up_the_statuses() {
    let row = |value: &str, tail: &str, since: &str| Item {
        short: value.into(),
        tail: tail.into(),
        since: since.into(),
        ..item(value, "far too wide for this screen", None)
    };
    let items = [row("t1", "working", "12m"), row("t2", "done", "3m"), row("t3", "idle", "")];
    let rows = draw(&items, &layout(&items, &[0, 1, 2], None), "", 26);
    let rows: Vec<String> = rows.iter().map(|l| plain(l)).collect();
    assert_eq!(rows, ["o t1  t1       working 12m", "o t2  t2       done 3m", "o t3  t3       idle"]);
}

#[test]
fn every_row_stays_on_its_own_line_whatever_the_width_and_script() {
    let place = "\u{9879}\u{76ee}\u{6587}\u{6863}-\u{6d4b}\u{8bd5}\u{76ee}\u{5f55}";
    let row = |value: &str, name: &str| Item {
        short: format!("{name} \u{b7} {place}"),
        tail: "\x1b[2mworking\x1b[22m".into(),
        ..item(value, &format!("{name}  {place}  working"), None)
    };
    let items = [row("t1", "docs"), row("t2", "\u{8d6b}\u{5c14}\u{5fb7}")];
    for (cols, query) in [(80, ""), (46, ""), (40, ""), (24, "a query longer than the screen is wide")] {
        let lines = draw(&items, &layout(&items, &[0, 1], None), "", cols as usize - MARGINS);
        let mut t = ghostty_vt::Terminal::new(cols, 8, 0);
        t.write(screen((cols, 8), "herdr-core", query, "recent \u{b7} 2", &lines, (0, 0), "48;5;237").as_bytes());
        let rows = t.screen_rows();
        assert!(rows[0].starts_with("  herdr-core"), "{cols}: the title scrolled away\n{}", rows.join("\n"));
        assert!(rows[1].contains('\u{258f}'), "{cols}: the cursor\n{}", rows.join("\n"));
        for (at, value) in [(3, "t1"), (4, "t2")] {
            assert!(rows[at].contains(value) && rows[at].contains("working"), "{cols}\n{}", rows.join("\n"));
        }
        assert!(rows[5].trim().is_empty() && rows[7].contains("move"), "{cols}\n{}", rows.join("\n"));
    }
}

#[test]
fn the_row_under_the_cursor_is_a_shade_of_the_terminals_own_background() {
    assert_eq!(tint("#282c34", true).as_deref(), Some("48;2;61;65;72"), "lighter on a dark theme");
    assert_eq!(tint("#eff1f5", true).as_deref(), Some("48;2;222;224;228"), "darker on a light one");
    assert_eq!(tint("#282c34", false).as_deref(), Some("48;5;237"));
    assert_eq!(tint("#eff1f5", false).as_deref(), Some("48;5;254"));
    // Unknown: no background to guess wrong, the bar at its left says it all.
    let s = screen((40, 8), "herdr-core", "", "recent \u{b7} 1", &["o t1".into()], (0, 0), "");
    assert!(s.contains("\x1b[m\x1b[36m\u{258c}\x1b[39m o t1"), "{s:?}");
}

#[test]
fn one_read_can_hold_many_keys() {
    use Key::*;
    assert_eq!(keys(b"be\t\r"), [Text('b'), Text('e'), Tab, Enter]);
    assert_eq!(keys(b"\x1b[A\x1bOB\x1b"), [Up, Down, Cancel]);
    assert_eq!(keys("\u{e9}\x7f\x1bx\x1b[1;5C".as_bytes()), [Text('\u{e9}'), Back, Other, Other]);
}

#[test]
fn children_sit_under_their_parent_with_guide_lines() {
    let items = [
        item("t1", "", None),
        item("t2", "", None),
        item("t4", "", Some("t1")),
        item("t5", "", Some("t1")),
        item("t6", "", Some("t4")),
        item("t7", "", Some("t9")),
    ];
    let want =
        ["o t1", "o \u{251c}\u{2500} t4", "o \u{2502}  \u{2514}\u{2500} t6", "o \u{2514}\u{2500} t5", "o t2", "o t7"];
    let rows: Vec<String> = table(&items, usize::MAX).iter().map(|l| plain(l)).collect();
    assert_eq!(rows, want, "a child of a finished parent is a root");
}

#[test]
fn many_children_fold_until_opened() {
    let mut items = vec![item("t1", "", None)];
    items.extend((2..=6).map(|n| item(&format!("t{n}"), "", Some("t1"))));
    items.push(item("t7", "", Some("t6")));
    let all: Vec<usize> = (0..items.len()).collect();
    let rows: Vec<Row> = layout(&items, &all, Some(&HashSet::new())).into_iter().map(|(r, _)| r).collect();
    assert_eq!(rows, [Row::Item(0), Row::Item(1), Row::Item(2), Row::More { parent: 0, hidden: 4 }]);
    assert_eq!(layout(&items, &all, Some(&HashSet::from(["t1".into()]))).len(), items.len());
}

#[test]
fn folding_never_hides_what_needs_you() {
    let mut items = vec![item("t1", "", None)];
    items.extend((2..=7).map(|n| item(&format!("t{n}"), "", Some("t1"))));
    items.push(Item { needs_you: true, ..item("t8", "", Some("t6")) });
    let all: Vec<usize> = (0..items.len()).collect();
    let shown = draw(&items, &layout(&items, &all, Some(&HashSet::new())), "", 80);
    let want = [
        "o t1",
        "o \u{251c}\u{2500} t2",
        "o \u{251c}\u{2500} t3",
        "o \u{251c}\u{2500} t6",
        "o \u{2502}  \u{2514}\u{2500} t8",
        "  \u{2514}\u{2500} 3 more",
    ];
    let shown: Vec<String> = shown.iter().map(|l| plain(l)).collect();
    assert_eq!(shown, want, "with the parent that leads to it");
}

#[test]
fn a_change_keeps_the_order_and_the_cursor_on_its_row() {
    let kid = |value: &str, needs_you| Item { needs_you, ..item(value, "", Some("t1")) };
    let before = [item("t1", "", None), kid("t2", false), kid("t3", false), kid("t4", true), kid("t5", false)];
    // t4 no longer needs you, and new ones came: sorted first, they go last.
    let mut now = [kid("t6", false), item("t7", "", None), kid("t4", false)].to_vec();
    now.extend([kid("t2", false), kid("t3", false), item("t1", "", None), kid("t5", false)]);
    settle(&mut now, &before);
    let values: Vec<&str> = now.iter().map(|i| i.value.as_str()).collect();
    assert_eq!(values, ["t1", "t2", "t3", "t4", "t5", "t6", "t7"]);

    let mut open = HashSet::new();
    let mut row = |value: &str, more| find(&now, "", &mut open, &(more, value.into()));
    assert_eq!(row("t1", true), Some(3), "the fold is still there");
    assert_eq!(row("t9", false), None, "gone");
    assert_eq!(row("t4", false), Some(3), "its fold opens rather than swallow the cursor");
    assert_eq!(row("t1", true), Some(0), "nothing folded any more: the parent");
}

#[test]
fn a_note_is_cut_to_what_its_row_has_left() {
    let mut asks = item("t1", "boss           blocked", None);
    (asks.short, asks.tail, asks.note) = ("boss".into(), "blocked".into(), "Apply 3 changes?".into());
    let items = [asks, Item { note: "boom".into(), ..item("t2", "a-longer-name  error", None) }];
    let rows = |cols| draw(&items, &layout(&items, &[0, 1], None), "", cols);
    let notes = ["o t1  boss           blocked  Apply 3 changes?", "o t2  a-longer-name  error    boom"];
    assert_eq!(rows(80), notes, "lined up");
    assert_eq!(rows(38)[0], "o t1  boss           blocked  Apply 3\u{2026}", "the columns stay");
    assert_eq!(rows(27)[0], "o t1  boss \u{b7} Appl\u{2026}  blocked", "a narrow screen has it too");
}

#[test]
fn colors_are_kept_but_never_matched_or_counted() {
    let label = "t1 \x1b[33mworking\x1b[22;39m here";
    assert_eq!(plain(label), "t1 working here");
    assert!(!matches(label, "33m"));
    assert_eq!(clip(label, 6), "t1 \x1b[33mwor\x1b[22;39m", "a cut never leaks its color");
}

#[test]
fn a_match_keeps_its_parents_on_screen() {
    let items = [
        item("t1", "boss", None),
        item("t2", "web", None),
        item("t4", "mid", Some("t1")),
        item("t6", "tests", Some("t4")),
    ];
    assert_eq!(visible(&items, "tests"), [0, 2, 3]);
    assert_eq!(visible(&items, ""), [0, 1, 2, 3]);
}

#[test]
fn a_search_lands_on_the_closest_match() {
    let new = Item { search: vec!["new".into(), "a shell here".into()], fresh: true, ..item("", "", None) };
    let items = [
        new,
        item("t1", "boss", None),
        item("t2", "tests", Some("t1")),
        item("t3", "docs working here", None),
        item("t4", "web", None),
    ];
    let lands = |query: &str| {
        let rows = layout(&items, &visible(&items, query), None);
        let (Row::Item(i), _) = rows[best(&items, query)] else { panic!("not an item") };
        items[i].value.as_str()
    };
    assert_eq!(lands("tests"), "t2", "not the parent shown above it");
    assert_eq!(lands("we"), "t4", "a name's start beats scattered letters");
    assert_eq!(lands("her"), "t3", "what runs beats a new shell");
    assert_eq!((lands("new"), lands("")), ("", ""), "a new shell when asked for, or with no search");
}

#[test]
fn a_search_marks_the_letters_it_found_and_dims_what_only_leads_there() {
    // Marked letters in brackets, dim text in braces.
    let show = |line: &String| {
        let marks = [("\x1b[22m\x1b[4m\x1b[36m", "["), ("\x1b[24m\x1b[39m", "]"), ("\x1b[2m", "{"), ("\x1b[22m", "}")];
        marks.iter().fold(line.clone(), |line, (code, mark)| line.replace(code, mark)).replace("][", "")
    };
    let kid = Item { note: "tests?".into(), since: "3m".into(), ..item("t3", "my tests  sh", Some("t1")) };
    let items = [item("t1", "boss  pi", None), kid, item("t4", "the west", None)];
    let search = |query: &str| -> Vec<String> {
        let rows = layout(&items, &visible(&items, query), None);
        draw(&items, &rows, query, 80).iter().map(show).collect()
    };
    assert_eq!(
        search("Tes"),
        ["o {t1     boss  pi}", "o {\u{2514}\u{2500} }t3  my [tes]ts  sh {3m}  tests?", "o [t]4     th[e] we[s]t"],
        "in one piece where it can be, never in what isn't searched"
    );
    assert_eq!(search("3")[1], "o {\u{2514}\u{2500} }t[3]  my tests  sh {3m}  tests?");
    assert_eq!(search("")[0], "o t1     boss  pi");
}

#[test]
fn a_long_list_says_how_much_is_above_and_below() {
    let lines: Vec<String> = (1..=20).map(|n| format!("row{n}")).collect();
    // A low screen spends no line on air; a tall one does.
    for (cols, rows, rule, fits) in [(80, 10, 2, 6), (24, 10, 2, 6), (80, 18, 4, 11)] {
        let shown = |top: usize| {
            let mut t = ghostty_vt::Terminal::new(cols, rows, 0);
            let page = screen((cols, rows), "herdr-core", "", "recent \u{b7} 20", &lines, (top, top), "");
            t.write(page.as_bytes());
            let rows = t.screen_rows();
            let last = rows.last().unwrap().trim_end().to_string();
            (rows[rule].trim_end().to_string(), rows[rule + 1..=rule + fits].join("\n"), last)
        };
        let (rule, seen, last) = shown(0);
        assert!(!rule.contains("more") && last.ends_with(&format!("\u{2193} {} more", 20 - fits)), "{rule}\n{last}");
        assert!(seen.contains("row1 ") || seen.contains("row1\n"), "{seen}");
        let (rule, seen, last) = shown(5);
        assert!(rule.ends_with("\u{2191} 5 more") && last.ends_with(&format!("\u{2193} {} more", 15 - fits)), "{last}");
        assert!(seen.contains("row6") && seen.contains(&format!("row{}", 5 + fits)), "no row is lost to it: {seen}");
        let (rule, _, last) = shown(20 - fits);
        assert!(rule.contains("\u{2191}") && !last.contains("more"), "{rule}\n{last}");
    }
}

#[test]
fn fuzzy_matching_is_an_ordered_subsequence() {
    assert!(matches("t3  reviewer  live", "rvw"));
    assert!(matches("t3  Reviewer", "REV"));
    assert!(!matches("t3  reviewer", "rt"));
    assert!(matches("anything", ""));
}
