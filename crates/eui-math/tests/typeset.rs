//! The subset typeset, its refusals, and its limits (spec 03 §1.5).

use eui_math::{svg, typeset, Formula, MathError, Options, Path};

type Res = Result<(), MathError>;

fn text(src: &str) -> Result<Formula, MathError> {
    typeset(src, &Options { display: false, size: 20.0 })
}

fn display(src: &str) -> Result<Formula, MathError> {
    typeset(src, &Options { display: true, size: 20.0 })
}

fn rects(f: &Formula) -> usize {
    f.paths.iter().filter(|p| matches!(p, Path::Rect(_))).count()
}

fn fills(f: &Formula) -> usize {
    f.paths.iter().filter(|p| matches!(p, Path::Fill(_))).count()
}

#[test]
fn a_letter_is_one_italic_glyph() -> Res {
    let f = text("x")?;
    assert_eq!(fills(&f), 1);
    assert!(f.width > 5.0 && f.width < 15.0, "{f:?}");
    assert!(f.height > 5.0 && f.height < 12.0, "{f:?}");
    Ok(())
}

#[test]
fn a_superscript_sits_above_the_baseline_and_smaller() -> Res {
    let x = text("x")?;
    let x2 = text("x^2")?;
    assert_eq!(fills(&x2), 2);
    assert!(x2.height > x.height + 2.0, "{} vs {}", x2.height, x.height);
    assert!(x2.width > x.width, "{} vs {}", x2.width, x.width);
    Ok(())
}

#[test]
fn a_subscript_hangs_below() -> Res {
    let f = text("x_i")?;
    assert!(f.depth > 2.0, "{f:?}");
    Ok(())
}

#[test]
fn a_fraction_has_its_bar_and_grows_in_display() -> Res {
    let t = text(r"\frac{a}{b}")?;
    let d = display(r"\frac{a}{b}")?;
    assert_eq!(rects(&t), 1);
    assert!(d.height + d.depth > t.height + t.depth, "display {d:?} text {t:?}");
    Ok(())
}

#[test]
fn a_binomial_has_no_bar_and_two_parentheses() -> Res {
    let f = display(r"\binom{n}{k}")?;
    assert_eq!(rects(&f), 0);
    assert_eq!(fills(&f), 4);
    Ok(())
}

#[test]
fn a_root_draws_its_sign_and_its_bar() -> Res {
    let f = text(r"\sqrt{x}")?;
    assert_eq!(rects(&f), 1);
    assert_eq!(fills(&f), 2);
    let i = text(r"\sqrt[3]{x}")?;
    assert_eq!(fills(&i), 3);
    assert!(i.width > f.width);
    Ok(())
}

#[test]
fn a_sum_in_display_takes_its_limits_above_and_below() -> Res {
    let d = display(r"\sum_{i=1}^{n} i")?;
    let t = text(r"\sum_{i=1}^{n} i")?;
    assert!(d.height + d.depth > (t.height + t.depth) * 1.5, "display {} text {}", d.height + d.depth, t.height + t.depth);
    assert!(d.width < t.width + 10.0);
    Ok(())
}

#[test]
fn an_integral_keeps_its_limits_beside_it() -> Res {
    let f = display(r"\int_0^1 x\,dx")?;
    assert!(f.width > 40.0, "{f:?}");
    Ok(())
}

#[test]
fn delimiters_grow_with_what_they_hold() -> Res {
    let plain = text("(x)")?;
    let tall = text(r"\left( \frac{\frac{a}{b}}{\frac{c}{d}} \right)")?;
    assert!(tall.height + tall.depth > (plain.height + plain.depth) * 2.0);
    Ok(())
}

#[test]
fn a_very_tall_delimiter_is_assembled_from_parts() -> Res {
    let src = r"\left( \begin{matrix} 1 \\ 2 \\ 3 \\ 4 \\ 5 \\ 6 \\ 7 \\ 8 \end{matrix} \right)";
    let f = text(src)?;
    // Eight digits, and each parenthesis made of more than one glyph.
    assert!(fills(&f) > 8 + 2, "{}", fills(&f));
    Ok(())
}

#[test]
fn the_matrix_kinds_and_cases() -> Res {
    for (env, extra) in [("matrix", 0), ("pmatrix", 2), ("bmatrix", 2), ("vmatrix", 2), ("Bmatrix", 2)] {
        let f = text(&format!(r"\begin{{{env}}} a & b \\ c & d \end{{{env}}}"))?;
        assert!(fills(&f) >= 4 + extra, "{env}: {}", fills(&f));
    }
    let c = display(r"f(x) = \begin{cases} 0 & x < 0 \\ 1 & \text{otherwise} \end{cases}")?;
    assert!(c.width > 100.0);
    Ok(())
}

#[test]
fn accents_and_bars() -> Res {
    assert_eq!(fills(&text(r"\hat{x}")?), 2);
    assert_eq!(fills(&text(r"\vec{v}")?), 2);
    assert_eq!(rects(&text(r"\overline{AB}")?), 1);
    assert_eq!(rects(&text(r"\underline{x}")?), 1);
    Ok(())
}

#[test]
fn styles_pick_their_alphabets() -> Res {
    for src in [r"\mathbb{R}", r"\mathcal{L}", r"\mathbf{v}", r"\mathrm{d}", r"\alpha\beta\Gamma", r"\sin x", r"\operatorname{tr} A"] {
        let f = text(src)?;
        assert!(!f.paths.is_empty(), "{src}");
    }
    Ok(())
}

#[test]
fn unknown_commands_are_refused_with_their_place() {
    let e = text(r"x + \foo").err();
    assert_eq!(e.map(|e| e.to_string()), Some(r"math: unknown command \foo (at character 4)".to_string()));
}

#[test]
fn a_missing_brace_is_refused() {
    let e = text(r"\frac{a}{b").err();
    assert!(e.is_some_and(|e| e.message == "missing }"));
}

#[test]
fn macros_and_align_are_refused_by_name() {
    assert!(text(r"\newcommand{\x}{y}").err().is_some_and(|e| e.message.contains("newcommand")));
    assert!(text(r"\begin{align} a \end{align}").err().is_some_and(|e| e.message.contains("align")));
}

#[test]
fn the_limits_hold() {
    assert!(text(&"x".repeat(4097)).is_err());
    let deep = format!("{}x{}", "{".repeat(33), "}".repeat(33));
    assert!(text(&deep).err().is_some_and(|e| e.message.contains("nest")));
    let ok = format!("{}x{}", "{".repeat(32), "}".repeat(32));
    assert!(text(&ok).is_ok());
    let wide = format!(r"\begin{{matrix}} {} \end{{matrix}}", vec!["1"; 17].join(" & "));
    assert!(text(&wide).err().is_some_and(|e| e.message.contains("columns")));
    // The largest matrix a source holds still typesets: the glyph cap is a
    // backstop behind the source's, which no formula of 4 KiB reaches.
    let full = format!(r"\left( \begin{{matrix}} {} \end{{matrix}} \right)", vec![vec!["x^2_1"; 16].join(" & "); 16].join(r" \\ "));
    assert!(full.len() <= eui_math::MAX_SOURCE, "{}", full.len());
    assert!(text(&full).is_ok());
}

#[test]
fn an_svg_is_vector_and_sized() -> Res {
    let f = display(r"e^{i\pi} + 1 = 0")?;
    let s = svg(&f);
    assert!(s.starts_with("<svg") && s.contains("<path fill=\"currentColor\" d=\"M"), "{s}");
    Ok(())
}

/// The reference set (§1.5.6), as SVG, for a look by eye:
/// `cargo test -p eui-math --test typeset -- reference --nocapture`.
#[test]
fn reference() -> Res {
    let set = [
        r"\frac{1}{1 + \frac{1}{1 + \frac{1}{x}}}",
        r"x_i^2 + y_{i+1}^{n-1}",
        r"\sqrt[3]{x^3 + y^3} \le \sqrt{x^2+1}",
        r"\sum_{k=0}^{n} \binom{n}{k} = 2^n",
        r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
        r"\left( \frac{a}{b} \right)^2 \left[ \sum_i x_i \right]",
        r"\begin{pmatrix} a & b \\ c & d \end{pmatrix} \begin{bmatrix} 1 \\ 2 \end{bmatrix} \begin{vmatrix} x & y \\ z & w \end{vmatrix}",
        r"|x| = \begin{cases} x & x \ge 0 \\ -x & \text{otherwise} \end{cases}",
        r"\hat{x} + \bar{y} + \vec{v} + \tilde{a} + \dot{q} + \overline{z w}",
        r"\lim_{n \to \infty} \left(1 + \frac{1}{n}\right)^n = e",
        r"\mathbb{R}^n, \mathcal{L}, \mathbf{F} = m\mathbf{a}, \alpha\beta\gamma\Omega",
        r"f(x) = \sin x \cos y - \log_2 n",
    ];
    for src in set {
        let f = display(src)?;
        println!("SVG\t{}", svg(&f));
    }
    Ok(())
}
