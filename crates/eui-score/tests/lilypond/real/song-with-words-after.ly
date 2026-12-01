\version "2.25.18"
\pointAndClickOff
\include "english.ly"
% A round, traditional, set for one voice: written for the engraver's
% tests, in the way a file kept by hand for years tends to look.

\header {
  title = \markup { \override #'(font-name . "Linux Biolinum") "Frère Jacques" }
  % subtitle = \markup { \epsfile #X #20 #"bells.eps" }
  composer = ""
  poet = ""
  arranger = ""
  img = \markup { \epsfile #X #25 #"bell.eps" }
  tagline = \markup { \column { \center-column { \img \fontsize #-3 "a round, sung in turn" } } }
}

#(set-global-staff-size 18)

\paper {
  #(set-paper-size "a5")
  % #(set-paper-size "a5" 'landscape)
  line-width = 105\mm
  indent = 0.0\mm
  system-system-spacing = #'((basic-distance . 11) (minimum-distance . 7) (padding . 1))
  score-markup-spacing = #'((basic-distance . 10) (padding . 0.5))
  ragged-bottom = ##t
  ragged-last-bottom = ##t
  page-count = #1
}

settings = {
  \clef treble
  \key f \major
  \time 2/4
  \set Score.barNumberVisibility = ##f
}

\layout {
  \context {
    \Score
    \override MetronomeMark.stencil = ##f % no tempo printed
    \override DynamicText.stencil = ##f
  }
  \context {
    \Lyrics
    \override LyricText.font-name = "Linux Biolinum"
    \override LyricText.font-size = #-2
    \override LyricText.minimum-Y-extent = #'(-0.8 . 0.8)
  }
}

tune = \relative c' {
  f8 g a f
  f8 g a f
  a8 bf c4
  a8 bf c4
  \time 3/4
  c8. d16 c8 bf a8[ f]
  c'8. d16 c8 bf a8[ f]
  \time 2/4
  f8 c f4
  f8 c f4
  \bar "|."
}

words = \lyricmode {
  Frè -- re Jac -- ques, frè -- re Jac -- ques,
  dor -- mez -- vous? dor -- mez -- vous?
  Son -- nez les ma -- ti -- nes, son -- nez les ma -- ti -- nes:
  ding, dang, dong. Ding, dang, dong.
}

tune = \context ChoirStaff = "V"
<<
  \new Voice <<
    \context Voice = V { << \settings \tune >> \stopStaff }
    % \new Lyrics \lyricsto "V" { \words }
  >>
>>

\book {
  \score {
    \tune
    \layout { }
  }
  \markup {
    \vspace #1
    \hspace #10
    \override #'(font-name . "Linux Biolinum")
    \fontsize #-1
    \column {
      "Frère Jacques, frère Jacques,   "
      "dormez-vous ? dormez-vous ?     "
      "                                "
      "Sonnez les matines,             "
      "sonnez les matines :            "
      "ding, dang, dong.               "
      "Ding, dang, dong.               "
    }
    \column { " "
      { \hspace #4 \epsfile #X #8 #"bell.eps" }
    }
  }
}
