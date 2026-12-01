\version "2.27.5"
\header {
        title="A Jig in Three Parts"
        composer="written for the engraver's tests"
        encoder="eui-score"
}
tune = \fixed c'{
        \tempo 4 = 116
        \time 6/8
        \key d \major
        \repeat volta 2 {
                d8 fis a d' a fis |
                g8 b d' b g e |
                d8 fis a a b a |
                g8 fis e e4 r8 |
                d8 fis a d' a fis |
                g8 b d' e' d' b |
                a8 fis d e fis e |
                d4. d4 r8 |
        }
        \section
        \key g \major
        g8 b d' g' d' b |
        c'8 e' g' e' c' a |
        b8 d' g' fis' e' d' |
        a4 b8 c'4 a8 |
        g8 b d' g' fis' g' |
        e'8 c' a fis a c' |
        b8 g e fis a fis |
        g4. g4 r8 |
        \section
        \key e \minor
        e8 g b e' b g |
        fis8 a dis' fis' dis' b |
        e8 g b b c' b |
        a8 g fis e4 r8 |
        g8 a b e' fis' g' |
        fis'8 e' dis' e' b g |
        a8 fis dis e fis dis |
        e4. e4 r8 \bar "|." |
}
