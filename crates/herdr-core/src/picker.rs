//! A small fuzzy picker for commands run in a terminal without a target, and
//! the row layout `hc ls` shares with it.

use std::collections::HashSet;

use crate::attach::{RawMode, out, read_stdin, take_replies, window_size};

/// A parent with many children shows the first of them, any that need you, and
/// a "N more" row for the rest until opened or searched.
const FOLD_KEEP: usize = 2;

/// Columns the rows leave free: the cursor and a space, and as much at the right.
const MARGINS: usize = 4;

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
    /// How long the tail has been so, like "3m".
    pub since: String,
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

/// One line per row, the heads padded so the rest lines up, with what `query`
/// found marked. If a row is wider than `cols`, all switch to the short form,
/// cut to fit with the tail kept.
fn draw(items: &[Item], rows: &[(Row, String)], query: &str, cols: usize) -> Vec<String> {
    let item = |row: &Row| match row {
        Row::Item(i) => Some(&items[*i]),
        Row::More { .. } => None,
    };
    let heads = rows.iter().filter_map(|(row, prefix)| Some(width(prefix) + width(&item(row)?.head)));
    let head_width = heads.max().unwrap_or(0);
    let since = |item: &Item| match item.since.as_str() {
        "" => String::new(),
        since => format!(" \x1b[2m{since}\x1b[22m"),
    };
    // The mark, the head and the gaps after them are on every row.
    let room = cols.saturating_sub(head_width + 4);
    let widest = |text: fn(&Item) -> &str| {
        let widths = rows.iter().filter_map(|(row, _)| item(row)).map(|i| width(text(i)) + width(&since(i)));
        widths.max().unwrap_or(0)
    };
    let (rests, tails) = (widest(|i| &i.rest), widest(|i| &i.tail));
    let line = |(row, prefix): &(Row, String)| {
        let item = match row {
            Row::Item(i) => &items[*i],
            Row::More { hidden, .. } => return format!("  \x1b[2m{prefix}{hidden} more\x1b[22m"),
        };
        let guide = if prefix.is_empty() { String::new() } else { format!("\x1b[2m{prefix}\x1b[22m") };
        let (head, since) = (guide + &item.head, since(item));
        let found = matches(&item.search.join(" "), query);
        let mark = |parts| if found { highlight(parts, query) } else { parts };
        let pad = |cells: usize| " ".repeat(cells);
        // A long note never costs the list its columns: it gets what is left.
        let note = |sep: &str, room: usize| match room.saturating_sub(width(sep)) {
            left if left > 0 && !item.note.is_empty() => format!("{sep}{}", fit(&item.note, left)),
            _ => String::new(),
        };
        let gap = pad(head_width - width(&head));
        let body = if rests <= room {
            let note = note("  ", room - rests);
            let gap2 = pad(if note.is_empty() { 0 } else { rests - width(&item.rest) - width(&since) });
            let [head, rest, _] = mark([head, item.rest.clone(), String::new()]);
            format!("{head}{gap}  {rest}{since}{gap2}{note}")
        } else {
            let room = room.saturating_sub(tails + 2);
            let short = fit(&item.short, room);
            let note = note(" \u{b7} ", room.saturating_sub(width(&short)));
            let gap2 = pad(room.saturating_sub(width(&short) + width(&note)));
            let [head, short, tail] = mark([head, short, item.tail.clone()]);
            format!("{head}{gap}  {short}{note}{gap2}  {tail}{since}")
        };
        match found {
            true => format!("{} {body}", item.mark).trim_end().to_string(),
            // Only here because something under it was found.
            false => format!("{} \x1b[2m{}\x1b[22m", item.mark, plain(&body).trim_end()),
        }
    };
    rows.iter().map(line).collect()
}

/// The parts of a row with the letters `query` found marked: in one piece where
/// it can be, best at the start of a word, else one by one like `matches`.
fn highlight(parts: [String; 3], query: &str) -> [String; 3] {
    let text: Vec<char> = plain(&parts.join(" ")).chars().collect();
    let query: Vec<char> = query.chars().collect();
    let same = |a: &char, b: &char| a.to_lowercase().eq(b.to_lowercase());
    let whole = (0..text.len())
        .filter(|&i| text[i..].len() >= query.len() && query.iter().zip(&text[i..]).all(|(q, c)| same(q, c)))
        .min_by_key(|&i| i > 0 && text[i - 1] != ' ');
    let mut from = 0;
    let mut next = |q: &char| {
        from += text[from..].iter().position(|c| same(q, c))? + 1;
        Some(from - 1)
    };
    let hits: Vec<usize> = match whole {
        Some(i) => (i..i + query.len()).collect(),
        None => query.iter().map_while(&mut next).collect(),
    };
    let mut at = 0;
    parts.map(|part| {
        let (mut out, mut code) = (String::new(), String::new());
        // What a marked letter leaves for a moment.
        let (mut color, mut dim) = ("\x1b[39m".to_string(), "");
        for (shown, c) in shown_chars(&part) {
            if !shown {
                code.push(c);
                out.push(c);
                if c == 'm' {
                    match code.as_str() {
                        "\x1b[2m" => dim = "\x1b[2m",
                        "\x1b[22m" => dim = "",
                        _ => color = code.clone(),
                    }
                    code.clear();
                }
                continue;
            }
            match hits.contains(&at) && c != ' ' {
                true => out.push_str(&format!("\x1b[22m\x1b[4m\x1b[36m{c}\x1b[24m{color}{dim}")),
                false => out.push(c),
            }
            at += 1;
        }
        at += 1; // the space between two parts
        out
    })
}

/// Every item as a tree, nothing folded: the `hc ls` table.
pub fn table(items: &[Item], cols: usize) -> Vec<String> {
    let all: Vec<usize> = (0..items.len()).collect();
    draw(items, &layout(items, &all, None), "", cols)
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

/// As much of the label as fits in `cells`, with all its color codes: a cut
/// must not leak a color into what follows.
fn clip(label: &str, cells: usize) -> String {
    if width(label) <= cells {
        return label.into();
    }
    let (mut out, mut text) = (String::new(), String::new());
    let mut full = false;
    for (shown, c) in shown_chars(label) {
        if shown && !full {
            text.push(c);
            full = ghostty_vt::width(&text) > cells;
        }
        if !shown || !full {
            out.push(c);
        }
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

/// How many lines are not rows. A tall screen has room to breathe.
fn frame(rows: usize) -> usize {
    if rows < 16 { 4 } else { 7 }
}

/// The background of the row under the cursor: a shade of the terminal's own,
/// so it suits any theme.
fn tint(background: &str, truecolor: bool) -> Option<String> {
    let channel = |at: usize| u32::from_str_radix(background.get(at..at + 2)?, 16).ok();
    let rgb = [channel(1)?, channel(3)?, channel(5)?];
    let dark = rgb[0] * 3 + rgb[1] * 6 + rgb[2] < 1280;
    if !truecolor {
        return Some(if dark { "48;5;237" } else { "48;5;254" }.into());
    }
    let [r, g, b] = rgb.map(|c| if dark { c + (255 - c) / 10 } else { c - c / 14 });
    Some(format!("48;2;{r};{g};{b}"))
}

/// The whole screen: title, prompt with the order and match count, a rule,
/// the rows scrolled so the `selected` one shows, and key hints on the last
/// line. How many rows are out of view stands on the lines around them.
fn screen(
    (cols, rows): (u16, u16),
    title: &str,
    query: &str,
    tally: &str,
    lines: &[String],
    (selected, top): (usize, usize),
    tint: &str,
) -> String {
    let (cols, rows) = (cols as usize, rows as usize);
    let (inner, height) = (cols.saturating_sub(MARGINS), rows.saturating_sub(frame(rows)));
    let between = |left: &str, right: &str| " ".repeat(inner.saturating_sub(width(left) + width(right)));
    let more = |arrow: char, n: usize| if n == 0 { String::new() } else { format!("{arrow} {n} more") };

    // A long query scrolls: its end, where typing happens, stays in view.
    let mut query = query;
    while width(query) + 3 > inner && !query.is_empty() {
        query = &query[query.chars().next().map_or(0, char::len_utf8)..];
    }
    let hint = if query.is_empty() { "type to search" } else { "" };
    let prompt = format!("\x1b[36m\u{203a}\x1b[39m {query}\x1b[36m\u{258f}\x1b[39m\x1b[2m{hint}\x1b[22m");
    let tally = if width(&prompt) + width(tally) + 2 > inner { "" } else { tally };
    let above = more('\u{2191}', top);
    let above = if above.is_empty() { above } else { format!(" {above}") };
    let rule = "\u{2500}".repeat(inner.saturating_sub(width(&above)));

    let title = format!("  \x1b[1m{}\x1b[22m", clip(title, inner));
    let prompt = format!("  {}{}\x1b[2m{tally}\x1b[22m", clip(&prompt, inner), between(&prompt, tally));
    let rule = format!("  \x1b[2m{rule}{above}\x1b[22m");
    let mut page =
        if frame(rows) > 4 { vec!["".into(), title, "".into(), prompt, rule] } else { vec![title, prompt, rule] };
    for (i, line) in lines.iter().enumerate().skip(top).take(height) {
        let line = clip(line, inner);
        page.push(if i == selected {
            let rest = " ".repeat(cols.saturating_sub(width(&line) + 2));
            format!("\x1b[{tint}m\x1b[36m\u{258c}\x1b[39m {line}{rest}\x1b[0m")
        } else {
            format!("  {line}")
        });
    }
    // Only the hints that fit: a last line that wraps would scroll the title away.
    let below = more('\u{2193}', lines.len().saturating_sub(top + height));
    let mut hints = String::new();
    for (key, does) in [("\u{2191}\u{2193}", "move"), ("enter", "choose"), ("esc", "quit"), ("tab", "sort")] {
        let gap = if hints.is_empty() { "" } else { "   " };
        let next = format!("{hints}{gap}{key} \x1b[2m{does}\x1b[22m");
        if width(&next) + width(&below) + 2 > inner {
            break;
        }
        hints = next;
    }
    let hints = format!("  {hints}{}\x1b[2m{below}\x1b[22m", between(&hints, &below));
    // Drawn in one go (2026), so a list that changes doesn't flicker.
    format!("\x1b[?2026h\x1b[H\x1b[2J{}\x1b[{rows};1H{hints}\x1b[?2026l", page.join("\r\n"))
}

/// The rows on show: all with `open` folds, or what `query` finds.
fn listed(items: &[Item], query: &str, open: &HashSet<String>) -> Vec<(Row, String)> {
    layout(items, &visible(items, query), query.is_empty().then_some(open))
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
        listed(items, query, open).iter().position(|(row, _)| key(items, row) == *want)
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
    out(b"\x1b[?1049h\x1b[?25l\x1b]11;?\x1b\\");
    let truecolor = std::env::var("COLORTERM").is_ok_and(|c| c == "truecolor" || c == "24bit");
    let mut theme = crate::viewers::Display::default();
    let (mut query, mut selected, mut top, mut carry) = (String::new(), 0usize, 0usize, Vec::new());
    let (mut open, mut drawn) = (HashSet::new(), String::new());
    let chosen = loop {
        if let Some(mut new) = news() {
            // Where the cursor is now: a key may have moved it since the last drawing.
            let (items, rows) = (&orders[sort].1, listed(&orders[sort].1, &query, &open));
            let was = rows.get(selected.min(rows.len().saturating_sub(1))).map(|(row, _)| key(items, row));
            settle(&mut new[sort].1, items);
            orders = new;
            if let Some(at) = was.and_then(|was| find(&orders[sort].1, &query, &mut open, &was)) {
                selected = at;
            }
        }
        let (name, items) = &orders[sort];
        let rows = listed(items, &query, &open);
        selected = selected.min(rows.len().saturating_sub(1));
        let size = window_size();
        let height = (size.1 as usize).saturating_sub(frame(size.1 as usize)).max(1);
        top = top.min(selected).max((selected + 1).saturating_sub(height));
        let cols = (size.0 as usize).saturating_sub(MARGINS);
        let lines = draw(items, &rows, &query, cols);
        let there = items.iter().filter(|i| !i.fresh).count();
        let found = visible(items, &query).into_iter().filter(|&i| !items[i].fresh).count();
        let of = if query.is_empty() { String::new() } else { format!("{found} of ") };
        let tint = theme.bg.as_deref().and_then(|bg| tint(bg, truecolor)).unwrap_or_default();
        let now = screen(size, title, &query, &format!("{name} \u{b7} {of}{there}"), &lines, (selected, top), &tint);
        if now != drawn {
            out(now.as_bytes());
            drawn = now;
        }

        let Some(input) = next_input(&mut carry) else { break None };
        let (input, _) = take_replies(&input, &mut theme);
        let mut leave = None;
        for key in keys(&input) {
            match key {
                Key::Cancel => leave = Some(None),
                // Whatever was typed in the same read filters first.
                Key::Enter => {
                    let items = &orders[sort].1;
                    let rows = listed(items, &query, &open);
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
    if theme.bg.is_none() {
        read_stdin(100); // the terminal's answer, which must not end up as someone's typing
    }
    out(b"\x1b[?25h\x1b[?1049l");
    chosen
}

#[cfg(test)]
mod tests;
