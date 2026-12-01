\version "2.19.81"
#(set-global-staff-size 18)

% Four short tunes in one book, written for the engraver's tests: a title
% for the set, each score's own title its tune's, a number in a circle
% beside each tune's first line.

\book {
  \paper {
    system-system-spacing.basic-distance = #10
    print-all-headers = ##t
    top-margin = 1\cm
    right-margin = 1.5\cm
    left-margin = 1.5\cm
  }
  \header {
    title = \markup { \override #'(font-name . "Linux Libertine") \fontsize # 4 \bold "Four Tunes" }
    subtitle = "A Set for the Engraver"
    page-count = 1
    tagline = ##f
  }
  \markup { \vspace #1 }

  \score {
    \new Staff \transpose c c' {
      \set Staff.instrumentName = \markup { \combine \draw-circle #2.2 #.2 ##f \vcenter \halign #CENTER \huge \number "1" }
      \key d \major \time 4/4 \partial 4
      a4 |
      d'4 d'8 e' fis'4 e'8 d' |
      b4 a d'8. e'16 fis'8 g' |
      a'4 fis' e'8d' b a |
      b4 e' 4 e'2 |

      d'4 fis'8 a' b'4 a'8 fis' |
      g'4 e' cis'8. d'16 e'8 fis' |
      d'8 b a fis e8. fis16 a8 b |
      d'2 d'4 \bar "|."
    }
    \header {
      title = \markup { \vspace #1 \override #'(font-name . "Linux Libertine") \fontsize # 1 \bold "I. Over the Hill" }
      opus = ##f
      subtitle = ##f
    }
  }

  \score {
    \new Staff \transpose c c' {
      \set Staff.instrumentName = \markup { \combine \draw-circle #2.2 #.2 ##f \vcenter \halign #CENTER \huge \number "2" }
      \key d \major \time 2/2 \partial 8
      \repeat volta 2 {
        a8 |
        d'8 fis' a' fis' d' fis' a' fis' |
        g'8 b' g' e' cis' e' a e' |
        d'8 fis' a' d'' b' g' e' g' |
        fis'8 d' e' cis' d'[ d' d'] \bar ":|."
      } \break
      a'8 |
      b'8 g' g' b' a' fis' fis' a' |
      g'8 e' e' g' fis' d' d' fis' |
      e'8 g' fis' a' g' b' a' cis'' |
      d''8 a' fis' a' d'[ d' d'] \bar "|."
    }
    \header {
      title = \markup { \override #'(font-name . "Linux Libertine") \fontsize # 1 \bold "II. The Ferry Reel" }
      opus = ##f
      subtitle = ##f
    }
  }

  \score {
    \new Staff \transpose c c' {
      \set Staff.instrumentName = \markup { \combine \draw-circle #2.2 #.2 ##f \vcenter \halign #CENTER \huge \number "3" }
      \key b \minor \time 2/2 \partial 8
      \repeat volta 2 {
        fis8
        b4 b8 cis' d' cis' b d' |
        a4 a8 b cis' d' e' cis' |
        b4 b8 cis' d' e' fis' a' |
        g'8 e' fis' d' b16[ b b8] b
      } \break
      fis'8
      b'8 a' fis' a' b'4 a'8 fis' |
      e'8 fis' g' e' fis'4 e'8 d' |
      cis'8 d' e' fis' g' e' cis' a |
      b8 d' cis' a b16[b b8] b \bar "|."
    }
    \header {
      title = \markup { \override #'(font-name . "Linux Libertine") \fontsize # 1 \bold "III. Calm Water" }
      opus = ##f
      subtitle = ##f
    }
  }

  \score {
    \new Staff \transpose c c' {
      \set Staff.instrumentName = \markup { \combine \draw-circle #2.2 #.2 ##f \vcenter \halign #CENTER \huge \number "4" }
      \key e \minor \time 6/8 \partial 8
      \repeat volta 2 {
        b,8 |
        e8 g b e' b g |
        d8 fis a d' a fis |
        e8 g b e' fis' g' |
        fis'8 d' b e4
      } \break
      b8 |
      e'8 fis' g' fis' e' d' |
      b8 d' e' fis'4 d'8 |
      e'8 g' fis' e' d' b |
      a8 fis d e4 \bar "|."
    }
    \header {
      title = \markup { \override #'(font-name . "Linux Libertine") \fontsize # 1 \bold "IV. Òran Beag" }
      opus = ##f
      subtitle = ##f
    }
  }
}
