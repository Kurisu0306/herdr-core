//! A small fuzzy picker for commands run in a terminal without a target, and
//! the row layout `hc ls` shares with it.

use std::collections::HashSet;

use crate::attach::{RawMode, out, read_stdin, window_size};

/// A parent with many children shows the first of them, any that need you, and
/// a "N more" row for the rest until opened or searched.
const FOLD_KEEP: usize = 2;

#[derive(Clone, Default)]
pub struct Item {
    pub value: String,
    /// One column left of the tree guides, like a colored status dot.
    pub mark: String,
    /// The column the tree guides indent, like the address.
    pub head: String,
    /// The rest of the row, already lined up across items.
    pub rest: String,
    /// What a narrow screen shows instead of `rest`: a few words, then `tail`
    /// at the right edge.
    pub short: String,
    pub tail: String,
    /// Why it stands there, like what a blocked agent asks: cut to what the
    /// row has left.
    pub note: String,
    /// The parent item's value: filtering keeps parents of a match on screen.
    pub parent: Option<String>,
    /// What typing searches, the most telling first, like the address and name.
    pub search: Vec<String>,
    /// Starts something new: a search prefers what is already there.
    pub fresh: bool,
    /// Waits for you, like a blocked agent: folding never hides it.
    pub needs_you: bool,
}

/// The items in one order, and the order's name.
pub type Order = (&'static str, Vec<Item>);

#[derive(PartialEq, Debug)]
enum Row {
    Item(usize),
    /// Children of the item at `parent` folded away, `hidden` items in all.
    More {
        parent: usize,
        hidden: usize,
    },
}

/// The `shown` items in tree order with guide prefixes: each child right
/// under its parent, and a child whose parent isn't shown is a root. With
/// `fold`, parents whose value is not in it fold their children.
fn layout(items: &[Item], shown: &[usize], fold: Option<&HashSet<String>>) -> Vec<(Row, String)> {
    let kids = |i: usize| -> Vec<usize> {
        shown.iter().copied().filter(|&k| items[k].parent.as_deref() == Some(items[i].value.as_str())).collect()
    };
    fn count(k: usize, kids: &dyn Fn(usize) -> Vec<usize>) -> usize {
        1 + kids(k).into_iter().map(|c| count(c, kids)).sum::<usize>()
    }
    fn needs_you(k: usize, items: &[Item], kids: &dyn Fn(usize) -> Vec<usize>) -> bool {
        items[k].needs_you || kids(k).into_iter().any(|c| needs_you(c, items, kids))
    }
    fn walk(
        i: usize,
        items: &[Item],
        own: String,
        below: String,
        kids: &dyn Fn(usize) -> Vec<usize>,
        fold: Option<&HashSet<String>>,
        out: &mut Vec<(Row, String)>,
    ) {
        out.push((Row::Item(i), own));
        let kids_here = kids(i);
        let (mut shown, mut rest) = (kids_here.clone(), Vec::new());
        if fold.is_some_and(|open| !open.contains(&items[i].value)) {
            let keep = |(n, k): &(usize, usize)| *n < FOLD_KEEP || needs_you(*k, items, kids);
            let (kept, folded): (Vec<_>, Vec<_>) = kids_here.into_iter().enumerate().partition(keep);
            // A row that says "1 more" is no shorter than the one it hides.
            if folded.len() > 1 {
                shown = kept.into_iter().map(|(_, k)| k).collect();
                rest = folded.into_iter().map(|(_, k)| k).collect();
            }
        }
        for (n, &k) in shown.iter().enumerate() {
            let last = n + 1 == shown.len() && rest.is_empty();
            let (own, next) = if last { ("\u{2514}\u{2500} ", "   ") } else { ("\u{251c}\u{2500} ", "\u{2502}  ") };
            walk(k, items, format!("{below}{own}"), format!("{below}{next}"), kids, fold, out);
        }
        if !rest.is_empty() {
            let hidden = rest.iter().map(|&k| count(k, kids)).sum();
            out.push((Row::More { parent: i, hidden }, format!("{below}\u{2514}\u{2500} ")));
        }
    }
    let mut out = Vec::new();
    for &i in shown {
        let root = items[i].parent.as_deref().is_none_or(|p| !shown.iter().any(|&s| items[s].value == p));
        if root {
            walk(i, items, String::new(), String::new(), &kids, fold, &mut out);
        }
    }
    out
}

/// One line per row, the heads padded so the rest lines up. Rows wider than
/// `cols` switch to the short form, cut to fit with the tail kept.
fn draw(items: &[Item], rows: &[(Row, String)], cols: usize) -> Vec<String> {
    let head = |i: usize, prefix: &str| format!("{prefix}{}", items[i].head);
    let width = rows
        .iter()
        .filter_map(|(row, prefix)| match row {
            Row::Item(i) => Some(self::width(&head(*i, prefix))),
            Row::More { .. } => None,
        })
        .max()
        .unwrap_or(0);
    let lines = |rest: &dyn Fn(&Item) -> String| -> Vec<String> {
        rows.iter()
            .map(|(row, prefix)| match row {
                Row::Item(i) => {
                    let head = head(*i, prefix);
                    let pad = width - self::width(&head);
                    format!("{} {head}{}  {}", items[*i].mark, " ".repeat(pad), rest(&items[*i])).trim_end().to_string()
                }
                Row::More { hidden, .. } => format!("  {prefix}\x1b[2m{hidden} more\x1b[22m"),
            })
            .collect()
    };
    let wide = lines(&|item| item.rest.clone());
    if wide.iter().all(|line| self::width(line) <= cols) {
        // A long note never costs the list its columns.
        let noted = |((row, _), line): (&(Row, String), String)| match row {
            Row::Item(i) if !items[*i].note.is_empty() => match cols.saturating_sub(self::width(&line) + 2) {
                0 => line,
                room => format!("{line}  {}", fit(&items[*i].note, room)),
            },
            _ => line,
        };
        return rows.iter().zip(wide).map(noted).collect();
    }
    lines(&|item| {
        let tail = self::width(&item.tail);
        let room = cols.saturating_sub(width + 4 + tail + 2 * usize::from(tail > 0));
        let short = [item.short.as_str(), &item.note].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>();
        let short = fit(&short.join(" \u{b7} "), room);
        let gap = room.saturating_sub(self::width(&short));
        let sep = if tail > 0 { "  " } else { "" };
        format!("{short}{}{sep}{}", " ".repeat(gap), item.tail)
    })
}

/// Every item as a tree, nothing folded: the `hc ls` table.
pub fn table(items: &[Item], cols: usize) -> Vec<String> {
    let all: Vec<usize> = (0..items.len()).collect();
    draw(items, &layout(items, &all, None), cols)
}

/// Items matching `query`, plus the parents of each match.
fn visible(items: &[Item], query: &str) -> Vec<usize> {
    let mut keep: Vec<bool> = items.iter().map(|i| matches(&i.search.join(" "), query)).collect();
    for i in 0..items.len() {
        if !keep[i] {
            continue;
        }
        let mut parent = items[i].parent.as_deref();
        while let Some(p) = parent.and_then(|p| items.iter().position(|it| it.value == p)) {
            keep[p] = true;
            parent = items[p].parent.as_deref();
        }
    }
    (0..items.len()).filter(|&i| keep[i]).collect()
}

/// The row a search puts the cursor on, among the rows it shows: the best
/// match, not a parent that is only there for its child. Typing no more than
/// part of a word never chooses to start something new over what already runs.
fn best(items: &[Item], query: &str) -> usize {
    let query = query.to_lowercase();
    if query.is_empty() {
        return 0;
    }
    // A whole field, the start of a word, inside one, or letters here and there.
    let rank = |item: &Item| {
        let close = |field: &String| match format!(" {}", field.to_lowercase()) {
            f if f[1..] == query => 0,
            f if f.contains(&format!(" {query}")) => 1,
            f if f.contains(&query) => 2,
            _ => 3,
        };
        let (close, field) = item.search.iter().map(close).zip(0..).min()?;
        matches(&item.search.join(" "), &query).then_some((item.fresh && close > 0, close, field))
    };
    let rows = layout(items, &visible(items, &query), None);
    let ranked = rows.iter().zip(0..).filter_map(|((row, _), at)| match row {
        Row::Item(i) => Some((rank(&items[*i])?, at)),
        Row::More { .. } => None,
    });
    ranked.min().map_or(0, |(_, at)| at)
}

/// Labels may carry color codes (`ESC [ ... m`); this walks the visible text.
fn shown_chars(label: &str) -> impl Iterator<Item = (bool, char)> + '_ {
    let mut in_code = false;
    label.chars().map(move |c| {
        let code = in_code || c == '\x1b';
        in_code = code && c != 'm';
        (!code, c)
    })
}

/// The label without its color codes.
pub fn plain(label: &str) -> String {
    shown_chars(label).filter(|(shown, _)| *shown).map(|(_, c)| c).collect()
}

/// How many cells the label takes up on screen.
pub fn width(label: &str) -> usize {
    ghostty_vt::width(&plain(label))
}

/// As much of the label as fits in `cells`, color codes kept.
fn clip(label: &str, cells: usize) -> String {
    if width(label) <= cells {
        return label.into();
    }
    let (mut out, mut text) = (String::new(), String::new());
    for (shown, c) in shown_chars(label) {
        if shown {
            text.push(c);
            if ghostty_vt::width(&text) > cells {
                break;
            }
        }
        out.push(c);
    }
    out
}

/// The label, cut with an ellipsis if it doesn't fit in `cells`.
fn fit(label: &str, cells: usize) -> String {
    if width(label) <= cells {
        return label.into();
    }
    clip(label, cells.saturating_sub(1)).trim_end().to_string() + "\u{2026}"
}

/// Every character of `query` appears in `text`, in order.
fn matches(text: &str, query: &str) -> bool {
    let text = plain(text);
    let mut chars = text.chars().flat_map(char::to_lowercase);
    query.chars().flat_map(char::to_lowercase).all(|q| chars.any(|c| c == q))
}

#[derive(PartialEq, Debug)]
enum Key {
    Text(char),
    Enter,
    Cancel,
    Up,
    Down,
    Back,
    Tab,
    Other,
}

/// Every key in one read (a read may hold several, or text plus Enter).
fn keys(input: &[u8]) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        let (key, len) = match rest {
            [b'\r' | b'\n', ..] => (Key::Enter, 1),
            [0x03, ..] | [0x1b] => (Key::Cancel, 1),
            [0x10, ..] => (Key::Up, 1),
            [0x0e, ..] => (Key::Down, 1),
            [0x7f | 0x08, ..] => (Key::Back, 1),
            [b'\t', ..] => (Key::Tab, 1),
            [0x1b, b'[' | b'O', more @ ..] => {
                let end = more.iter().position(|b| (0x40..=0x7e).contains(b)).unwrap_or(more.len().saturating_sub(1));
                let key = match more.get(end) {
                    Some(b'A') => Key::Up,
                    Some(b'B') => Key::Down,
                    _ => Key::Other,
                };
                (key, end + 3)
            }
            [0x1b, ..] => (Key::Other, 2),
            _ => {
                let len = (1..=4.min(rest.len())).find(|n| std::str::from_utf8(&rest[..*n]).is_ok()).unwrap_or(1);
                match std::str::from_utf8(&rest[..len]).ok().and_then(|s| s.chars().next()) {
                    Some(c) if !c.is_control() => (Key::Text(c), len),
                    _ => (Key::Other, len),
                }
            }
        };
        keys.push(key);
        i += len.min(rest.len()).max(1);
    }
    keys
}

/// The next input, whole sequences only: a cut-off one waits for its rest, or
/// 50 ms (then it was a lone Esc). Empty after 100 ms of nothing, so a resize
/// gets redrawn. None: stdin closed or we were told to stop.
fn next_input(carry: &mut Vec<u8>) -> Option<Vec<u8>> {
    if crate::attach::terminated() {
        return None;
    }
    let chunk = read_stdin(if carry.is_empty() { 100 } else { 50 })?;
    let mut input = std::mem::take(carry);
    if !chunk.is_empty() {
        input.extend(chunk);
        *carry = input.split_off(crate::attach::incomplete_tail(&input));
    }
    Some(input)
}

/// The whole screen: title, prompt with the order and match count, a rule,
/// the rows scrolled so `selected` shows, and key hints on the last line.
fn screen(
    (cols, rows): (u16, u16),
    title: &str,
    query: &str,
    tally: &str,
    lines: &[String],
    selected: usize,
    top: usize,
) -> String {
    let (cols, rows) = (cols as usize, rows as usize);
    // A long query scrolls: its end, where typing happens, stays in view.
    let mut query = query;
    while width(query) + 4 > cols && !query.is_empty() {
        query = &query[query.chars().next().map_or(0, char::len_utf8)..];
    }
    let tally = if width(query) + tally.len() + 6 > cols { "" } else { tally };
    let gap = cols.saturating_sub(width(query) + tally.len() + 6);
    // Drawn in one go (2026), so a list that changes doesn't flicker.
    let mut s = format!("\x1b[?2026h\x1b[H\x1b[2J \x1b[1m{}\x1b[22m\r\n", clip(title, cols.saturating_sub(1)));
    s.push_str(&format!(" \x1b[36m\u{203a}\x1b[39m {query}\u{258f}{}\x1b[2m{tally}\x1b[22m\r\n", " ".repeat(gap)));
    s.push_str(&format!("\x1b[2m{}\x1b[22m\r\n", "\u{2500}".repeat(cols)));
    for (i, line) in lines.iter().enumerate().skip(top).take(rows.saturating_sub(4)) {
        let line = clip(line, cols.saturating_sub(2));
        if i == selected {
            let pad = cols.saturating_sub(width(&line) + 2);
            // The bar is dark on every theme, so its text is light on every theme.
            let bar =
                format!("\x1b[36m\u{203a}\x1b[39m {line}{}", " ".repeat(pad)).replace("\x1b[39m", "\x1b[38;5;252m");
            s.push_str(&format!("\x1b[48;5;237;38;5;252m{bar}\x1b[0m\r\n"));
        } else {
            s.push_str(&format!("  {line}\r\n"));
        }
    }
    // Only the hints that fit: a last line that wraps would scroll the title away.
    let mut hints = String::new();
    for hint in ["\u{2191}\u{2193} move", "enter choose", "esc quit", "tab sort"] {
        let next = if hints.is_empty() { format!(" {hint}") } else { format!("{hints}   {hint}") };
        if width(&next) > cols {
            break;
        }
        hints = next;
    }
    s.push_str(&format!("\x1b[{rows};1H\x1b[2m{hints}\x1b[22m\x1b[?2026l"));
    s
}

/// What a row is, whatever order the items are in: the item's value, or its
/// parent's for the children folded under it.
fn key(items: &[Item], row: &Row) -> (bool, String) {
    match row {
        Row::Item(i) => (false, items[*i].value.clone()),
        Row::More { parent, .. } => (true, items[*parent].value.clone()),
    }
}

/// Items that changed keep the order they had, new ones go last: nothing
/// moves while you aim at it. Tab sorts again.
fn settle(items: &mut [Item], before: &[Item]) {
    items.sort_by_cached_key(|i| before.iter().position(|b| b.value == i.value).unwrap_or(usize::MAX));
}

/// Where the row the cursor was on is now. If it would fold away, its parents
/// open instead. None: it is gone.
fn find(items: &[Item], query: &str, open: &mut HashSet<String>, was: &(bool, String)) -> Option<usize> {
    let at = |open: &HashSet<String>, want: &(bool, String)| {
        layout(items, &visible(items, query), query.is_empty().then_some(open))
            .iter()
            .position(|(row, _)| key(items, row) == *want)
    };
    let item = (false, was.1.clone());
    at(open, was).or_else(|| at(open, &item)).or_else(|| {
        let parent = |value: &str| items.iter().find(|i| i.value == value)?.parent.clone();
        let mut up = parent(&item.1);
        while let Some(p) = up {
            up = parent(&p);
            open.insert(p);
        }
        at(open, &item)
    })
}

/// Shows the items in the first of `orders` (Tab moves to the next); returns
/// the chosen value, or None on Esc / ctrl+c. Each order holds the same items.
/// `news` has them again when something changed.
pub fn pick(title: &str, mut orders: Vec<Order>, mut news: impl FnMut() -> Option<Vec<Order>>) -> Option<String> {
    let mut sort = 0;
    let _raw = RawMode::enter();
    crate::attach::catch_termination();
    out(b"\x1b[?1049h\x1b[?25l");
    let (mut query, mut selected, mut top, mut carry) = (String::new(), 0usize, 0usize, Vec::new());
    let (mut open, mut drawn) = (HashSet::new(), String::new());
    // The row under the cursor, to find it again when the items change.
    let mut cursor = None;
    let chosen = loop {
        if let Some(mut new) = news() {
            settle(&mut new[sort].1, &orders[sort].1);
            orders = new;
            if let Some(at) = cursor.and_then(|was| find(&orders[sort].1, &query, &mut open, &was)) {
                selected = at;
            }
        }
        let (name, items) = &orders[sort];
        let shown = visible(items, &query);
        let rows = layout(items, &shown, query.is_empty().then_some(&open));
        selected = selected.min(rows.len().saturating_sub(1));
        cursor = rows.get(selected).map(|(row, _)| key(items, row));
        let size = window_size();
        let height = (size.1 as usize).saturating_sub(4).max(1);
        top = top.min(selected).max((selected + 1).saturating_sub(height));
        let cols = (size.0 as usize).saturating_sub(2);
        let lines = draw(items, &rows, cols);
        let tally = format!("{name}  {}/{}", shown.len(), items.len());
        let now = screen(size, title, &query, &tally, &lines, selected, top);
        if now != drawn {
            out(now.as_bytes());
            drawn = now;
        }

        let Some(input) = next_input(&mut carry) else { break None };
        let mut leave = None;
        for key in keys(&input) {
            match key {
                Key::Cancel => leave = Some(None),
                // Whatever was typed in the same read filters first.
                Key::Enter => {
                    let items = &orders[sort].1;
                    let rows = layout(items, &visible(items, &query), query.is_empty().then_some(&open));
                    match rows.get(selected.min(rows.len().saturating_sub(1))) {
                        Some((Row::Item(i), _)) => leave = Some(Some(items[*i].value.clone())),
                        Some((Row::More { parent, .. }, _)) => {
                            open.insert(items[*parent].value.clone());
                        }
                        None => leave = Some(None),
                    }
                }
                Key::Up => selected = selected.saturating_sub(1),
                Key::Down => selected += 1,
                Key::Back => {
                    if query.pop().is_some() {
                        selected = best(&orders[sort].1, &query);
                    }
                }
                Key::Text(c) => {
                    query.push(c);
                    selected = best(&orders[sort].1, &query);
                }
                Key::Tab => {
                    sort = (sort + 1) % orders.len();
                    selected = best(&orders[sort].1, &query);
                }
                Key::Other => {}
            }
            if leave.is_some() {
                break;
            }
        }
        if let Some(result) = leave {
            break result;
        }
    };
    out(b"\x1b[?25h\x1b[?1049l");
    chosen
}

#[cfg(test)]
mod tests {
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
        assert_eq!(draw(std::slice::from_ref(&it), &rows, 80), ["o t1  a-long-name  pi  some-folder  done"]);
        let narrow = draw(std::slice::from_ref(&it), &rows, 24).remove(0);
        assert_eq!(width(&narrow), 24, "{narrow}");
        assert!(
            narrow.starts_with("o t1  herdr-core") && narrow.contains('\u{2026}') && narrow.ends_with("  done"),
            "{narrow}"
        );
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
            let lines = draw(&items, &layout(&items, &[0, 1], None), cols as usize - 2);
            let mut t = ghostty_vt::Terminal::new(cols, 8, 0);
            t.write(screen((cols, 8), "herdr-core", query, "recent  2/2", &lines, 0, 0).as_bytes());
            let rows = t.screen_rows();
            assert!(rows[0].starts_with(" herdr-core"), "{cols}: the title scrolled away\n{}", rows.join("\n"));
            assert!(rows[1].contains('\u{258f}'), "{cols}: the cursor\n{}", rows.join("\n"));
            for (at, value) in [(3, "t1"), (4, "t2")] {
                assert!(rows[at].contains(value) && rows[at].contains("working"), "{cols}\n{}", rows.join("\n"));
            }
            assert!(rows[5].trim().is_empty() && rows[7].contains("move"), "{cols}\n{}", rows.join("\n"));
        }
    }

    #[test]
    fn the_selected_row_brings_its_own_text_color() {
        // The terminal's own is dark on a light theme, and so is the bar.
        let lines = ["\x1b[33mo\x1b[39m t1  docs".to_string()];
        let s = screen((40, 8), "herdr-core", "", "recent  1/1", &lines, 0, 0);
        let bar = &s[s.find("\x1b[48;5;237").expect("a selection bar")..];
        let bar = &bar[..bar.find("\x1b[0m").unwrap()];
        assert!(bar.starts_with("\x1b[48;5;237;38;5;252m") && !bar.contains("\x1b[39m"), "{bar:?}");
        assert!(bar.contains("\x1b[33mo"), "the status dot keeps its color: {bar:?}");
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
        let want = [
            "o t1",
            "o \u{251c}\u{2500} t4",
            "o \u{2502}  \u{2514}\u{2500} t6",
            "o \u{2514}\u{2500} t5",
            "o t2",
            "o t7",
        ];
        assert_eq!(table(&items, usize::MAX), want, "a child of a finished parent is a root");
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
        let shown = draw(&items, &layout(&items, &all, Some(&HashSet::new())), 80);
        let want = [
            "o t1",
            "o \u{251c}\u{2500} t2",
            "o \u{251c}\u{2500} t3",
            "o \u{251c}\u{2500} t6",
            "o \u{2502}  \u{2514}\u{2500} t8",
            "  \u{2514}\u{2500} \x1b[2m3 more\x1b[22m",
        ];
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
        let mut asks = item("t1", "boss  blocked", None);
        (asks.short, asks.tail, asks.note) = ("boss".into(), "blocked".into(), "Apply 3 changes?".into());
        let items = [asks, item("t2", "a-longer-name  working", None)];
        let first = |cols| draw(&items, &layout(&items, &[0, 1], None), cols).remove(0);
        assert_eq!(first(80), "o t1  boss  blocked  Apply 3 changes?");
        assert_eq!(first(30), "o t1  boss  blocked  Apply 3\u{2026}", "the columns stay");
        assert_eq!(first(27), "o t1  boss \u{b7} Appl\u{2026}  blocked", "a narrow screen has it too");
    }

    #[test]
    fn colors_are_kept_but_never_matched_or_counted() {
        let label = "t1 \x1b[33mworking\x1b[22;39m here";
        assert_eq!(plain(label), "t1 working here");
        assert!(!matches(label, "33m"));
        assert_eq!(clip(label, 6), "t1 \x1b[33mwor");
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
    fn fuzzy_matching_is_an_ordered_subsequence() {
        assert!(matches("t3  reviewer  live", "rvw"));
        assert!(matches("t3  Reviewer", "REV"));
        assert!(!matches("t3  reviewer", "rt"));
        assert!(matches("anything", ""));
    }
}
