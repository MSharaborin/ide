use serde_json::Value;
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Color {
    Indexed(u8),
    Rgb([u8; 3]),
}

impl Default for Color {
    fn default() -> Self {
        Self::Indexed(0)
    }
}

impl From<u8> for Color {
    fn from(index: u8) -> Self {
        Self::Indexed(index)
    }
}

impl Color {
    pub fn parse(value: &Value) -> Option<Self> {
        if let Some(index) = value.as_u64() {
            return u8::try_from(index).ok().map(Self::Indexed);
        }
        let hex = value.as_str()?.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
        Some(Self::Rgb([r, g, b]))
    }

    pub fn rgb(self) -> [u8; 3] {
        let index = match self {
            Self::Rgb(rgb) => return rgb,
            Self::Indexed(index) => index,
        };
        match index {
            0..=15 => [
                [0, 0, 0],
                [205, 0, 0],
                [0, 205, 0],
                [205, 205, 0],
                [0, 0, 238],
                [205, 0, 205],
                [0, 205, 205],
                [229, 229, 229],
                [127, 127, 127],
                [255, 0, 0],
                [0, 255, 0],
                [255, 255, 0],
                [92, 92, 255],
                [255, 0, 255],
                [0, 255, 255],
                [255, 255, 255],
            ][index as usize],
            16..=231 => {
                let c = index - 16;
                [c / 36, c / 6 % 6, c % 6].map(|v| if v == 0 { 0 } else { 55 + 40 * v })
            }
            _ => [8 + 10 * (index - 232); 3],
        }
    }
}

// SGR parameters after 38 (foreground) or 48 (background).
impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Indexed(i) => write!(f, "5;{i}"),
            Self::Rgb([r, g, b]) => write!(f, "2;{r};{g};{b}"),
        }
    }
}
