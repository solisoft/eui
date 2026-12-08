//! The reference set (spec 03 §1.5.6) held to the paths drawn when it was
//! accepted — by eye, against LaTeX's rendering of the same sources — to a
//! hundredth of a pixel at 20 px. A change that moves any of them changes
//! its digest: look at the new drawing (`--test typeset -- reference
//! --nocapture`), then write the new digest here.

use eui_math::{typeset, MathError, Options, Path};

/// FNV-1a over every number of the drawing, rounded to a hundredth.
fn digest(src: &str) -> Result<String, MathError> {
    let f = typeset(src, &Options { display: true, size: 20.0 })?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |v: f64| {
        let n = (v * 100.0).round() as i64;
        for b in n.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(f.width);
    eat(f.height);
    eat(f.depth);
    for p in &f.paths {
        match p {
            Path::Rect(r) => r.iter().for_each(|v| eat(*v)),
            Path::Fill(c) => c.iter().for_each(|v| eat(*v)),
        }
    }
    Ok(format!("{h:016x}"))
}

const SET: [(&str, &str); 12] = [
    (r"\frac{1}{1 + \frac{1}{1 + \frac{1}{x}}}", "1036cc1e79302177"),
    (r"x_i^2 + y_{i+1}^{n-1}", "87ef222792e5c17b"),
    (r"\sqrt[3]{x^3 + y^3} \le \sqrt{x^2+1}", "26d97451d39ba978"),
    (r"\sum_{k=0}^{n} \binom{n}{k} = 2^n", "7b4dd097f289bf27"),
    (r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}", "8bf6952028c8ee80"),
    (r"\left( \frac{a}{b} \right)^2 \left[ \sum_i x_i \right]", "59e7a6b502c54537"),
    (r"\begin{pmatrix} a & b \\ c & d \end{pmatrix} \begin{bmatrix} 1 \\ 2 \end{bmatrix} \begin{vmatrix} x & y \\ z & w \end{vmatrix}", "fb0da3507129d871"),
    (r"|x| = \begin{cases} x & x \ge 0 \\ -x & \text{otherwise} \end{cases}", "600cffef8e6d9424"),
    (r"\hat{x} + \bar{y} + \vec{v} + \tilde{a} + \dot{q} + \overline{z w}", "789bbfe0c85c1544"),
    (r"\lim_{n \to \infty} \left(1 + \frac{1}{n}\right)^n = e", "59b1fadccd2c1d5f"),
    (r"\mathbb{R}^n, \mathcal{L}, \mathbf{F} = m\mathbf{a}, \alpha\beta\gamma\Omega", "1f2b1c31b6572b42"),
    (r"f(x) = \sin x \cos y - \log_2 n", "7e71f71e12ed7696"),
];

#[test]
fn the_reference_set_draws_what_was_accepted() -> Result<(), MathError> {
    let mut moved = Vec::new();
    for (src, want) in SET {
        let got = digest(src)?;
        if got != want {
            moved.push(format!("    (r\"{src}\", \"{got}\"),"));
        }
    }
    assert!(moved.is_empty(), "moved:\n{}", moved.join("\n"));
    Ok(())
}
