//! Text drawn by uwc itself (window labels, messages): a font of 5x7 dots, so there is no font stack, drawn as the
//! strokes between them, so that it does not look like one. ASCII only; anything else is a box.

use std::collections::HashMap;

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::Transform,
};

/// Rows of 5 bits, most significant bit on the left.
pub fn glyph(c: char) -> [u8; 7] {
    match c {
        ' ' => [0; 7],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'a' => [0b00000, 0b00000, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111],
        'b' => [0b10000, 0b10000, 0b10110, 0b11001, 0b10001, 0b10001, 0b11110],
        'c' => [0b00000, 0b00000, 0b01110, 0b10000, 0b10000, 0b10001, 0b01110],
        'd' => [0b00001, 0b00001, 0b01101, 0b10011, 0b10001, 0b10001, 0b01111],
        'e' => [0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110],
        'f' => [0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000],
        'g' => [0b00000, 0b01111, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        'h' => [0b10000, 0b10000, 0b10110, 0b11001, 0b10001, 0b10001, 0b10001],
        'i' => [0b00100, 0b00000, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110],
        'j' => [0b00010, 0b00000, 0b00110, 0b00010, 0b00010, 0b10010, 0b01100],
        'k' => [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010],
        'l' => [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'm' => [0b00000, 0b00000, 0b11010, 0b10101, 0b10101, 0b10001, 0b10001],
        'n' => [0b00000, 0b00000, 0b10110, 0b11001, 0b10001, 0b10001, 0b10001],
        'o' => [0b00000, 0b00000, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        'p' => [0b00000, 0b00000, 0b11110, 0b10001, 0b11110, 0b10000, 0b10000],
        'q' => [0b00000, 0b00000, 0b01101, 0b10011, 0b01111, 0b00001, 0b00001],
        'r' => [0b00000, 0b00000, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000],
        's' => [0b00000, 0b00000, 0b01110, 0b10000, 0b01110, 0b00001, 0b11110],
        't' => [0b01000, 0b01000, 0b11100, 0b01000, 0b01000, 0b01001, 0b00110],
        'u' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b10011, 0b01101],
        'v' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'w' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010],
        'x' => [0b00000, 0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001],
        'y' => [0b00000, 0b00000, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        'z' => [0b00000, 0b00000, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00000, 0b00100],
        '"' => [0b01010, 0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '$' => [0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100],
        '%' => [0b11000, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b00011],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '\'' => [0b01100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '*' => [0b00000, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b00100, 0b01000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '/' => [0b00000, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b00000],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        ';' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b00100, 0b01000],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100],
        '@' => [0b01110, 0b10001, 0b00001, 0b01101, 0b10101, 0b10101, 0b01110],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        '\\' => [0b00000, 0b10000, 0b01000, 0b00100, 0b00010, 0b00001, 0b00000],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '^' => [0b00100, 0b01010, 0b10001, 0b00000, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '`' => [0b01000, 0b00100, 0b00010, 0b00000, 0b00000, 0b00000, 0b00000],
        '{' => [0b00010, 0b00100, 0b00100, 0b01000, 0b00100, 0b00100, 0b00010],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '}' => [0b01000, 0b00100, 0b00100, 0b00010, 0b00100, 0b00100, 0b01000],
        '~' => [0b00000, 0b00000, 0b01000, 0b10101, 0b00010, 0b00000, 0b00000],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// The strokes that a glyph consists of, from the middle of one dot to that of another: every dot to those next to it,
/// and slanting where there is no way around the corner.
fn strokes(bits: &[u8; 7]) -> Vec<[(i32, i32); 2]> {
    let on = |x: i32, y: i32| (0..5).contains(&x) && (0..7).contains(&y) && bits[y as usize] >> (4 - x) & 1 == 1;
    let mut out = Vec::new();
    for (x, y) in (0..7).flat_map(|y| (0..5).map(move |x| (x, y))).filter(|(x, y)| on(*x, *y)) {
        // (By itself it is a stroke of no length: a dot.)
        out.push([(x, y); 2]);
        for (dx, dy) in [(1, 0), (0, 1), (1, 1), (-1, 1)] {
            let corner = dx != 0 && dy != 0 && (on(x + dx, y) || on(x, y + dy));
            if on(x + dx, y + dy) && !corner {
                out.push([(x, y), (x + dx, y + dy)]);
            }
        }
    }
    out
}

/// How far `p` is from the line between `a` and `b`.
fn distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (along, to) = ((b.0 - a.0, b.1 - a.1), (p.0 - a.0, p.1 - a.1));
    let long = along.0 * along.0 + along.1 * along.1;
    let t = if long > 0.0 { ((to.0 * along.0 + to.1 * along.1) / long).clamp(0.0, 1.0) } else { 0.0 };
    (to.0 - t * along.0).hypot(to.1 - t * along.1)
}

/// How much of every device px of a glyph is ink, in rows of `5 * px`. Upright and level strokes are whole px.
fn ink(c: char, px: i32) -> Vec<f32> {
    let (w, h, size) = (5 * px, 7 * px, px as f32);
    let mut out = vec![0.0f32; (w * h) as usize];
    for [a, b] in strokes(&glyph(c)) {
        let middle = |d: (i32, i32)| ((d.0 as f32 + 0.5) * size, (d.1 as f32 + 0.5) * size);
        let (from, to) = (middle(a), middle(b));
        for y in a.1.min(b.1) * px..(a.1.max(b.1) + 1) * px {
            for x in a.0.min(b.0) * px..(a.0.max(b.0) + 1) * px {
                let away = distance((x as f32 + 0.5, y as f32 + 0.5), from, to);
                let there = &mut out[(y * w + x) as usize];
                *there = there.max((0.5 + size / 2.0 - away).clamp(0.0, 1.0));
            }
        }
    }
    out
}

/// Characters of one color.
pub type Span = (String, [f32; 4]);

/// How a block of text looks, in font px (each `px` device pixels square).
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub px: i32,
    pub pad: i32,
    /// Between lines.
    pub leading: i32,
    /// Width of the frame around it, in `border`.
    pub frame: i32,
    pub bg: [f32; 4],
    pub border: [f32; 4],
}

/// RGBA pixels of `lines` on a `bg` box, with their width and height.
pub fn pixels(lines: &[Vec<Span>], s: &Style) -> (Vec<u8>, i32, i32) {
    let columns =
        lines.iter().map(|l| l.iter().map(|(t, _)| t.chars().count()).sum::<usize>()).max().unwrap_or(0) as i32;
    let n = lines.len() as i32;
    let edge = s.pad + s.frame;
    // 5 columns per glyph and one between glyphs, 7 rows per line and `leading` between lines.
    let (gw, gh) = ((columns * 6 - 1).max(1) + 2 * edge, n * (7 + s.leading) - s.leading + 2 * edge);
    let (w, h) = (gw * s.px, gh * s.px);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    // Premultiplied, as textures are.
    let rgba = |c: [f32; 4]| [byte(c[0] * c[3]), byte(c[1] * c[3]), byte(c[2] * c[3]), byte(c[3])];
    let mut out = rgba(s.bg).repeat((w * h) as usize);
    let mut dot = |gx: i32, gy: i32, c: [u8; 4]| {
        for y in gy * s.px..(gy + 1) * s.px {
            for x in gx * s.px..(gx + 1) * s.px {
                let i = ((y * w + x) * 4) as usize;
                out[i..i + 4].copy_from_slice(&c);
            }
        }
    };
    for gy in 0..gh {
        for gx in 0..gw {
            if gx < s.frame || gy < s.frame || gx >= gw - s.frame || gy >= gh - s.frame {
                dot(gx, gy, rgba(s.border));
            }
        }
    }
    let mut drawn: HashMap<char, Vec<f32>> = HashMap::new();
    for (row, line) in lines.iter().enumerate() {
        let chars = line.iter().flat_map(|(t, c)| t.chars().map(move |ch| (ch, *c)));
        for (k, (ch, color)) in chars.enumerate() {
            let (left, top) = ((edge + k as i32 * 6) * s.px, (edge + row as i32 * (7 + s.leading)) * s.px);
            let color = rgba(color);
            for (i, part) in drawn.entry(ch).or_insert_with(|| ink(ch, s.px)).iter().enumerate() {
                let at = (((top + i as i32 / (5 * s.px)) * w + left + i as i32 % (5 * s.px)) * 4) as usize;
                for (to, c) in out[at..at + 4].iter_mut().zip(color) {
                    *to = (*to as f32 + (c as f32 - *to as f32) * part).round() as u8;
                }
            }
        }
    }
    (out, w, h)
}

/// The same as something to draw, with its size in device px.
pub fn buffer(lines: &[Vec<Span>], s: &Style) -> (MemoryRenderBuffer, i32, i32) {
    let (px, w, h) = pixels(lines, s);
    (MemoryRenderBuffer::from_slice(&px, Fourcc::Abgr8888, (w, h), 1, Transform::Normal, None), w, h)
}

/// `text` in lines of at most `columns` characters, broken at spaces where there are any.
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(8);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest: Vec<char> = line.chars().collect();
        while rest.len() > columns {
            let cut = rest[..=columns].iter().rposition(|c| *c == ' ').filter(|c| *c > columns / 3);
            let tail = rest.split_off(cut.unwrap_or(columns));
            out.push(rest.into_iter().collect());
            rest = tail.into_iter().skip(usize::from(cut.is_some())).collect();
        }
        out.push(rest.into_iter().collect());
    }
    out
}

/// `text` with what the font does not have written another way: letters without their accents, plain dashes and
/// quotes. What is left stays, and is drawn as a box.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let plain = match c {
            ' '..='~' => {
                out.push(c);
                continue;
            }
            'À'..='Å' | 'Ā' | 'Ă' | 'Ą' => "A",
            'à'..='å' | 'ā' | 'ă' | 'ą' => "a",
            'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
            'Ď' | 'Đ' | 'Ð' => "D",
            'ď' | 'đ' | 'ð' => "d",
            'È'..='Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
            'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
            'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
            'Ì'..='Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
            'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
            'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => "L",
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
            'Ñ' | 'Ń' | 'Ņ' | 'Ň' => "N",
            'ñ' | 'ń' | 'ņ' | 'ň' => "n",
            'Ò'..='Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => "O",
            'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
            'Ŕ' | 'Ŗ' | 'Ř' => "R",
            'ŕ' | 'ŗ' | 'ř' => "r",
            'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => "S",
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
            'Ţ' | 'Ť' | 'Ŧ' | 'Ț' => "T",
            'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
            'Ù'..='Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
            'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
            'Ý' | 'Ŷ' | 'Ÿ' => "Y",
            'ý' | 'ŷ' | 'ÿ' => "y",
            'Ź' | 'Ż' | 'Ž' => "Z",
            'ź' | 'ż' | 'ž' => "z",
            'Æ' => "AE",
            'æ' => "ae",
            'Œ' => "OE",
            'œ' => "oe",
            'ß' => "ss",
            '\u{2010}'..='\u{2015}' | '\u{2212}' => "-",
            '\u{2018}'..='\u{201b}' => "'",
            '\u{201c}'..='\u{201f}' | '«' | '»' => "\"",
            '…' => "...",
            '•' | '·' | '●' => "*",
            '→' => "->",
            '←' => "<-",
            '€' => "EUR",
            // Spaces of all sorts; marks that only change the letter before them or how it is shown are left out.
            '\t' | '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' => " ",
            c if c.is_control() => "",
            '\u{300}'..='\u{36f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' => "",
            c => {
                out.push(c);
                continue;
            }
        };
        out.push_str(plain);
    }
    out
}

/// At most `columns` characters of `text`, with dots where it was cut.
pub fn shorten(text: &str, columns: usize) -> String {
    if text.chars().count() <= columns {
        return text.to_string();
    }
    let start: String = text.chars().take(columns.saturating_sub(3)).collect();
    format!("{}...", start.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_wraps_at_spaces() {
        assert_eq!(wrap("one two three four", 9), ["one two", "three", "four"]);
        assert_eq!(wrap("a/very/long/path/without/spaces", 12), ["a/very/long/", "path/without", "/spaces"]);
        assert_eq!(wrap("two\nlines", 20), ["two", "lines"]);
        assert_eq!(wrap("", 20), [""; 0]);
    }

    #[test]
    fn titles_are_written_with_the_letters_there_are() {
        assert_eq!(plain("Café “Zoë” — naïve… Łódź"), "Cafe \"Zoe\" - naive... Lodz");
        assert_eq!(plain("e\u{301}t\u{a0}x\u{200b}y"), "et xy");
        assert_eq!(plain("日本"), "日本", "boxes, one for each");
        assert_eq!(shorten("abcdefghij", 10), "abcdefghij");
        assert_eq!(shorten("abcdef hijkl", 10), "abcdef...");
    }

    #[test]
    fn letters_are_strokes() {
        // Of one px they are the dots of the font, with a little in the corners.
        for c in ' '..='~' {
            let dots = glyph(c).map(|bits| (0..5).map(|x| (bits >> (4 - x) & 1) as f32).collect::<Vec<_>>()).concat();
            let right = |(is, dot): (&f32, &f32)| *is == *dot || (*dot == 0.0 && *is < 0.3);
            assert!(ink(c, 1).iter().zip(&dots).all(right), "{c}");
        }
        // An upright one is as wide as it is meant to be, with sharp edges.
        let l = ink('|', 3);
        assert_eq!(
            l[10 * 15..11 * 15].iter().map(|v| *v as i32).collect::<Vec<_>>(),
            [0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0]
        );
        // A slanting one has no steps: where two dots touch it is as wide as elsewhere.
        let slash = ink('/', 4);
        let row = |y: usize| slash[y * 20..(y + 1) * 20].iter().sum::<f32>();
        assert!((row(12) - row(14)).abs() < 0.5 && row(12) > 4.0, "{} {}", row(12), row(14));
    }

    #[test]
    fn every_printable_character_has_a_glyph() {
        let unknown = glyph('\u{e9}');
        for c in '!'..='~' {
            assert!(glyph(c) != [0; 7] && glyph(c) != unknown, "{c}");
        }
    }

    #[test]
    fn a_block_has_a_frame_and_its_lines_below_each_other() {
        let (white, blue, red) = ([1.0; 4], [0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 1.0]);
        let s = Style { px: 2, pad: 3, leading: 2, frame: 1, bg: blue, border: red };
        let (px, w, h) = pixels(&[vec![("ab".into(), white)], vec![("|".into(), white)]], &s);
        assert_eq!((w, h), ((11 + 8) * 2, (7 + 2 + 7 + 8) * 2));
        let at = |gx: i32, gy: i32| <[u8; 4]>::try_from(&px[((gy * 2 * w + gx * 2) * 4) as usize..][..4]).unwrap();
        assert_eq!((at(0, 0), at(1, 1), at(18, 23)), ([255, 0, 0, 255], [0, 0, 255, 255], [255, 0, 0, 255]));
        // The bar is the middle column of the second line's first character. (Its ends are round.)
        assert_eq!(
            (at(4 + 2, 4 + 10), at(4 + 2, 4 + 8), at(4 + 1, 4 + 10)),
            ([255; 4], [0, 0, 255, 255], [0, 0, 255, 255])
        );
    }
}
