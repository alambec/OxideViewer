//! Colour tables of functional images (PET), defined analytically.

/// A colour table from window output `t ∈ [0, 1]` to sRGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Colormap {
    /// Black, red, yellow, white.
    HotIron,
    /// HSV hue from blue (240°) to red (0°).
    Rainbow,
    Grey,
    /// White to black: the usual way to read PET alone.
    GreyInverted,
    /// Signed values around the middle of the window: deep blue (most
    /// negative), light blue, then light orange, deep red (most positive);
    /// the table of a dose error (Dose Type ERROR: under- and overdose).
    Diverging,
}

impl Colormap {
    pub const ALL: [Colormap; 4] = [
        Colormap::HotIron,
        Colormap::Rainbow,
        Colormap::Grey,
        Colormap::GreyInverted,
    ];

    /// Tables offered for signed values (a dose error): the diverging one
    /// first, the rainbow (blue to red) as an alternative.
    pub const SIGNED: [Colormap; 2] = [Colormap::Diverging, Colormap::Rainbow];

    /// Stable identifier (`data-*` attributes, settings).
    pub fn key(self) -> &'static str {
        match self {
            Colormap::HotIron => "hot-iron",
            Colormap::Rainbow => "rainbow",
            Colormap::Grey => "grey",
            Colormap::GreyInverted => "grey-inverted",
            Colormap::Diverging => "diverging",
        }
    }

    pub fn from_key(key: &str) -> Option<Colormap> {
        Colormap::ALL
            .into_iter()
            .chain(Colormap::SIGNED)
            .find(|c| c.key() == key)
    }

    /// Colour of window output `t` (clamped to `[0, 1]`).
    pub fn rgb(self, t: f64) -> [u8; 3] {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        match self {
            Colormap::HotIron => [byte(2.0 * t), byte(2.0 * t - 1.0), byte(4.0 * t - 3.0)],
            Colormap::Rainbow => {
                let h = (1.0 - t) * 4.0; // sextants of 60°, from 4 (blue) to 0 (red)
                let x = 1.0 - (h % 2.0 - 1.0).abs();
                let (r, g, b) = match h {
                    h if h < 1.0 => (1.0, x, 0.0),
                    h if h < 2.0 => (x, 1.0, 0.0),
                    h if h < 3.0 => (0.0, 1.0, x),
                    _ => (0.0, x, 1.0),
                };
                [byte(r), byte(g), byte(b)]
            }
            Colormap::Grey => [byte(t); 3],
            Colormap::GreyInverted => [byte(1.0 - t); 3],
            Colormap::Diverging => {
                // Each half runs from its saturated end to a light colour at
                // the middle; the middle itself is the positive side's.
                let lerp = |a: [f64; 3], b: [f64; 3], u: f64| -> [u8; 3] {
                    std::array::from_fn(|k| byte((a[k] + (b[k] - a[k]) * u) / 255.0))
                };
                const DEEP_BLUE: [f64; 3] = [0.0, 40.0, 200.0];
                const LIGHT_BLUE: [f64; 3] = [130.0, 210.0, 255.0];
                const LIGHT_ORANGE: [f64; 3] = [255.0, 210.0, 120.0];
                const DEEP_RED: [f64; 3] = [210.0, 0.0, 0.0];
                if t < 0.5 {
                    lerp(DEEP_BLUE, LIGHT_BLUE, t * 2.0)
                } else {
                    lerp(LIGHT_ORANGE, DEEP_RED, t * 2.0 - 1.0)
                }
            }
        }
    }

    /// 256 opaque RGBA entries, entry `i` being `rgb(i / 255)`: the palette
    /// of the shader and of `fusion::blend`.
    pub fn lut_rgba(self) -> Vec<u8> {
        (0..256)
            .flat_map(|i| {
                let [r, g, b] = self.rgb(f64::from(i) / 255.0);
                [r, g, b, 255]
            })
            .collect()
    }

    /// CSS gradient from the bottom (`t = 0`) to the top (`t = 1`), with
    /// `stops` colour stops (at least 2).
    pub fn css_gradient(self, stops: usize) -> String {
        let n = stops.max(2);
        let stops: Vec<String> = (0..n)
            .map(|i| {
                let t = i as f64 / (n - 1) as f64;
                let [r, g, b] = self.rgb(t);
                format!("rgb({r}, {g}, {b}) {}%", (t * 100.0).round())
            })
            .collect();
        format!("linear-gradient(to top, {})", stops.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_iron_ramps_red_then_green_then_blue() {
        let c = Colormap::HotIron;
        assert_eq!(c.rgb(0.0), [0, 0, 0]);
        assert_eq!(c.rgb(0.2), [102, 0, 0]);
        assert_eq!(c.rgb(0.6), [255, 51, 0]);
        assert_eq!(c.rgb(0.8), [255, 153, 51]);
        assert_eq!(c.rgb(1.0), [255, 255, 255]);
        assert_eq!(c.rgb(2.0), [255, 255, 255]);
        assert_eq!(c.rgb(f64::NAN), [0, 0, 0]);
    }

    #[test]
    fn rainbow_goes_from_blue_to_red() {
        let c = Colormap::Rainbow;
        assert_eq!(c.rgb(0.0), [0, 0, 255]);
        assert_eq!(c.rgb(0.25), [0, 255, 255]);
        assert_eq!(c.rgb(0.5), [0, 255, 0]);
        assert_eq!(c.rgb(0.75), [255, 255, 0]);
        assert_eq!(c.rgb(1.0), [255, 0, 0]);
    }

    #[test]
    fn grey_inverted_is_the_reverse_of_grey() {
        for i in 0..=10 {
            let t = f64::from(i) / 10.0;
            let [g, ..] = Colormap::Grey.rgb(t);
            let [inv, ..] = Colormap::GreyInverted.rgb(t);
            // Each is rounded: their sum is 255 give or take one.
            assert!(
                (254..=256).contains(&(u16::from(g) + u16::from(inv))),
                "{t}"
            );
        }
        assert_eq!(Colormap::GreyInverted.rgb(0.2), [204, 204, 204]);
    }

    #[test]
    fn lut_has_256_opaque_entries() {
        let lut = Colormap::HotIron.lut_rgba();
        assert_eq!(lut.len(), 1024);
        assert!(lut.chunks(4).all(|c| c[3] == 255));
        assert_eq!(&lut[51 * 4..51 * 4 + 3], &[102, 0, 0]);
    }

    #[test]
    fn diverging_is_blue_below_the_middle_and_red_above() {
        let c = Colormap::Diverging;
        assert_eq!(c.rgb(0.0), [0, 40, 200]);
        assert_eq!(c.rgb(0.5), [255, 210, 120]);
        assert_eq!(c.rgb(1.0), [210, 0, 0]);
        let [r, _, b] = c.rgb(0.49);
        assert!(b > r, "negative side is blue");
        let [r, _, b] = c.rgb(0.75);
        assert!(r > b, "positive side is red");
        assert!(!Colormap::ALL.contains(&c), "not offered for a PET");
    }

    #[test]
    fn keys_round_trip() {
        for c in Colormap::ALL.into_iter().chain(Colormap::SIGNED) {
            assert_eq!(Colormap::from_key(c.key()), Some(c));
        }
        assert_eq!(Colormap::from_key("jet"), None);
    }

    #[test]
    fn gradient_runs_bottom_to_top() {
        assert_eq!(
            Colormap::Grey.css_gradient(2),
            "linear-gradient(to top, rgb(0, 0, 0) 0%, rgb(255, 255, 255) 100%)"
        );
    }
}
