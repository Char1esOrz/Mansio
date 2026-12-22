//! Terminal color palette and color resolution.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// The colors used to render a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection_background: Rgb,
    /// The 16 ANSI colors: 8 normal followed by 8 bright.
    pub ansi: [Rgb; 16],
}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

/// A named terminal color scheme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    /// Stable identifier, stored in settings.
    pub id: &'static str,
    pub name: &'static str,
    /// Meant for a light background.
    pub light: bool,
    pub palette: Palette,
}

/// Built-in color schemes, using each scheme's published colors.
pub const THEMES: &[Theme] = &[
    Theme {
        id: "one-dark",
        name: "One Dark",
        light: false,
        palette: Palette::dark(),
    },
    Theme {
        id: "one-light",
        name: "One Light",
        light: true,
        palette: Palette::light(),
    },
    Theme {
        id: "catppuccin-mocha",
        name: "Catppuccin Mocha",
        light: false,
        palette: Palette {
            foreground: rgb(0xcdd6f4),
            background: rgb(0x1e1e2e),
            cursor: rgb(0xf5e0dc),
            selection_background: rgb(0x45475a),
            ansi: [
                rgb(0x45475a),
                rgb(0xf38ba8),
                rgb(0xa6e3a1),
                rgb(0xf9e2af),
                rgb(0x89b4fa),
                rgb(0xf5c2e7),
                rgb(0x94e2d5),
                rgb(0xbac2de),
                rgb(0x585b70),
                rgb(0xf38ba8),
                rgb(0xa6e3a1),
                rgb(0xf9e2af),
                rgb(0x89b4fa),
                rgb(0xf5c2e7),
                rgb(0x94e2d5),
                rgb(0xa6adc8),
            ],
        },
    },
    Theme {
        id: "catppuccin-latte",
        name: "Catppuccin Latte",
        light: true,
        palette: Palette {
            foreground: rgb(0x4c4f69),
            background: rgb(0xeff1f5),
            cursor: rgb(0xdc8a78),
            selection_background: rgb(0xbcc0cc),
            ansi: [
                rgb(0x5c5f77),
                rgb(0xd20f39),
                rgb(0x40a02b),
                rgb(0xdf8e1d),
                rgb(0x1e66f5),
                rgb(0xea76cb),
                rgb(0x179299),
                rgb(0xacb0be),
                rgb(0x6c6f85),
                rgb(0xd20f39),
                rgb(0x40a02b),
                rgb(0xdf8e1d),
                rgb(0x1e66f5),
                rgb(0xea76cb),
                rgb(0x179299),
                rgb(0xbcc0cc),
            ],
        },
    },
    Theme {
        id: "tokyo-night",
        name: "Tokyo Night",
        light: false,
        palette: Palette {
            foreground: rgb(0xc0caf5),
            background: rgb(0x1a1b26),
            cursor: rgb(0xc0caf5),
            selection_background: rgb(0x33467c),
            ansi: [
                rgb(0x15161e),
                rgb(0xf7768e),
                rgb(0x9ece6a),
                rgb(0xe0af68),
                rgb(0x7aa2f7),
                rgb(0xbb9af7),
                rgb(0x7dcfff),
                rgb(0xa9b1d6),
                rgb(0x414868),
                rgb(0xf7768e),
                rgb(0x9ece6a),
                rgb(0xe0af68),
                rgb(0x7aa2f7),
                rgb(0xbb9af7),
                rgb(0x7dcfff),
                rgb(0xc0caf5),
            ],
        },
    },
    Theme {
        id: "dracula",
        name: "Dracula",
        light: false,
        palette: Palette {
            foreground: rgb(0xf8f8f2),
            background: rgb(0x282a36),
            cursor: rgb(0xf8f8f2),
            selection_background: rgb(0x44475a),
            ansi: [
                rgb(0x21222c),
                rgb(0xff5555),
                rgb(0x50fa7b),
                rgb(0xf1fa8c),
                rgb(0xbd93f9),
                rgb(0xff79c6),
                rgb(0x8be9fd),
                rgb(0xf8f8f2),
                rgb(0x6272a4),
                rgb(0xff6e6e),
                rgb(0x69ff94),
                rgb(0xffffa5),
                rgb(0xd6acff),
                rgb(0xff92df),
                rgb(0xa4ffff),
                rgb(0xffffff),
            ],
        },
    },
    Theme {
        id: "gruvbox-dark",
        name: "Gruvbox Dark",
        light: false,
        palette: Palette {
            foreground: rgb(0xebdbb2),
            background: rgb(0x282828),
            cursor: rgb(0xebdbb2),
            selection_background: rgb(0x504945),
            ansi: [
                rgb(0x282828),
                rgb(0xcc241d),
                rgb(0x98971a),
                rgb(0xd79921),
                rgb(0x458588),
                rgb(0xb16286),
                rgb(0x689d6a),
                rgb(0xa89984),
                rgb(0x928374),
                rgb(0xfb4934),
                rgb(0xb8bb26),
                rgb(0xfabd2f),
                rgb(0x83a598),
                rgb(0xd3869b),
                rgb(0x8ec07c),
                rgb(0xebdbb2),
            ],
        },
    },
    Theme {
        id: "nord",
        name: "Nord",
        light: false,
        palette: Palette {
            foreground: rgb(0xd8dee9),
            background: rgb(0x2e3440),
            cursor: rgb(0xd8dee9),
            selection_background: rgb(0x434c5e),
            ansi: [
                rgb(0x3b4252),
                rgb(0xbf616a),
                rgb(0xa3be8c),
                rgb(0xebcb8b),
                rgb(0x81a1c1),
                rgb(0xb48ead),
                rgb(0x88c0d0),
                rgb(0xe5e9f0),
                rgb(0x4c566a),
                rgb(0xbf616a),
                rgb(0xa3be8c),
                rgb(0xebcb8b),
                rgb(0x81a1c1),
                rgb(0xb48ead),
                rgb(0x8fbcbb),
                rgb(0xeceff4),
            ],
        },
    },
    Theme {
        id: "solarized-dark",
        name: "Solarized Dark",
        light: false,
        palette: Palette {
            foreground: rgb(0x839496),
            background: rgb(0x002b36),
            cursor: rgb(0x93a1a1),
            selection_background: rgb(0x073642),
            ansi: [
                rgb(0x073642),
                rgb(0xdc322f),
                rgb(0x859900),
                rgb(0xb58900),
                rgb(0x268bd2),
                rgb(0xd33682),
                rgb(0x2aa198),
                rgb(0xeee8d5),
                rgb(0x002b36),
                rgb(0xcb4b16),
                rgb(0x586e75),
                rgb(0x657b83),
                rgb(0x839496),
                rgb(0x6c71c4),
                rgb(0x93a1a1),
                rgb(0xfdf6e3),
            ],
        },
    },
    Theme {
        id: "solarized-light",
        name: "Solarized Light",
        light: true,
        palette: Palette {
            foreground: rgb(0x657b83),
            background: rgb(0xfdf6e3),
            cursor: rgb(0x586e75),
            selection_background: rgb(0xeee8d5),
            ansi: [
                rgb(0x073642),
                rgb(0xdc322f),
                rgb(0x859900),
                rgb(0xb58900),
                rgb(0x268bd2),
                rgb(0xd33682),
                rgb(0x2aa198),
                rgb(0xeee8d5),
                rgb(0x002b36),
                rgb(0xcb4b16),
                rgb(0x586e75),
                rgb(0x657b83),
                rgb(0x839496),
                rgb(0x6c71c4),
                rgb(0x93a1a1),
                rgb(0xfdf6e3),
            ],
        },
    },
    Theme {
        id: "github-light",
        name: "GitHub Light",
        light: true,
        palette: Palette {
            foreground: rgb(0x1f2328),
            background: rgb(0xffffff),
            cursor: rgb(0x0969da),
            selection_background: rgb(0xb6e3ff),
            ansi: [
                rgb(0x24292f),
                rgb(0xcf222e),
                rgb(0x116329),
                rgb(0x4d2d00),
                rgb(0x0969da),
                rgb(0x8250df),
                rgb(0x1b7c83),
                rgb(0x6e7781),
                rgb(0x57606a),
                rgb(0xa40e26),
                rgb(0x1a7f37),
                rgb(0x633c01),
                rgb(0x218bff),
                rgb(0xa475f9),
                rgb(0x3192aa),
                rgb(0x8c959f),
            ],
        },
    },
];

/// The built-in theme with this id.
pub fn theme(id: &str) -> Option<&'static Theme> {
    THEMES.iter().find(|theme| theme.id == id)
}

impl Palette {
    /// Mansio's default dark palette.
    pub const fn dark() -> Self {
        Self {
            foreground: rgb(0xd7dae0),
            background: rgb(0x16181d),
            cursor: rgb(0xe6e9ef),
            selection_background: rgb(0x3e4451),
            ansi: [
                rgb(0x1c1f24),
                rgb(0xe06c75),
                rgb(0x98c379),
                rgb(0xe5c07b),
                rgb(0x61afef),
                rgb(0xc678dd),
                rgb(0x56b6c2),
                rgb(0xabb2bf),
                rgb(0x5c6370),
                rgb(0xef7b84),
                rgb(0xa9d68a),
                rgb(0xf0d197),
                rgb(0x7cc0f5),
                rgb(0xd699e6),
                rgb(0x6fcbd4),
                rgb(0xe6e9ef),
            ],
        }
    }

    /// Mansio's light palette.
    pub const fn light() -> Self {
        Self {
            foreground: rgb(0x2b2f36),
            background: rgb(0xfbfbfc),
            cursor: rgb(0x3b6fd8),
            selection_background: rgb(0xcfdcf5),
            ansi: [
                rgb(0x2b2f36),
                rgb(0xc8323f),
                rgb(0x3a8a3c),
                rgb(0x9a6a00),
                rgb(0x2f64c9),
                rgb(0x9b3aa8),
                rgb(0x13819c),
                rgb(0x8b9099),
                rgb(0x6b717c),
                rgb(0xdb4b57),
                rgb(0x4aa14c),
                rgb(0xb07e0c),
                rgb(0x4a7fe0),
                rgb(0xb052bd),
                rgb(0x2a9ab5),
                rgb(0x50555e),
            ],
        }
    }

    /// Resolves an xterm 256-color index.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[index as usize],
            16..=231 => {
                let i = index - 16;
                let level = |v: u8| if v == 0 { 0 } else { v * 40 + 55 };
                Rgb {
                    r: level(i / 36),
                    g: level((i / 6) % 6),
                    b: level(i % 6),
                }
            }
            232..=255 => {
                let v = (index - 232) * 10 + 8;
                Rgb { r: v, g: v, b: v }
            }
        }
    }

    /// The color for an entry of alacritty's color table (`0..COUNT`).
    pub fn table_color(&self, index: usize) -> Rgb {
        match index {
            0..=255 => self.indexed(index as u8),
            i if i == NamedColor::Foreground as usize => self.foreground,
            i if i == NamedColor::Background as usize => self.background,
            i if i == NamedColor::Cursor as usize => self.cursor,
            i if i == NamedColor::BrightForeground as usize => self.foreground,
            i if i == NamedColor::DimForeground as usize => dim(self.foreground),
            i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
                dim(self.ansi[i - NamedColor::DimBlack as usize])
            }
            _ => self.foreground,
        }
    }

    /// Resolves a cell color, honoring colors the program changed with OSC 4/10/11.
    pub(crate) fn resolve(&self, color: Color, overrides: &Colors) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Named(named) => {
                overrides[named].unwrap_or_else(|| self.table_color(named as usize))
            }
            Color::Indexed(index) => {
                overrides[index as usize].unwrap_or_else(|| self.indexed(index))
            }
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::dark()
    }
}

/// Darkens a color for the SGR "dim" attribute.
pub(crate) fn dim(color: Rgb) -> Rgb {
    let scale = |v: u8| ((v as u16 * 2) / 3) as u8;
    Rgb {
        r: scale(color.r),
        g: scale(color.g),
        b: scale(color.b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm_256_color_cube_and_grays() {
        let palette = Palette::dark();
        assert_eq!(palette.indexed(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(palette.indexed(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(
            palette.indexed(231),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(palette.indexed(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(
            palette.indexed(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
    }
}
