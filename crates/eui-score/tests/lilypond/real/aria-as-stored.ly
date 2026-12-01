\version "2.24.2"
#(set-global-staff-size 16)
%\pointAndClickOff
% An aria for flute, voice and continuo, written for the engraver's tests
% in the manner of an edition of the 1720s: an old print's letters in the
% words, a thorough bass, an ossia the \layout defines. The words are
% Matthias Claudius's (1779).
\header { title = "Aria"
  tagline = ##f
}
\paper {
  #(define fonts
     (set-global-fonts
      ; #:music "emmentaler"
      ;  #:factor (/ staff-height pt 20)
      ))
  line-width = 18.5 \cm
  ragged-last-bottom = ##f
  top-margin = 1.5\cm
  bottom-margin = 1.5\cm
  two-sided = ##t
  inner-margin = 12 \mm
  first-page-number = 2
  oddHeaderMarkup = \markup\fill-line {
    \null
    \fontsize #2
    \fromproperty #'page:page-number-string
  }
  evenHeaderMarkup = \markup\fill-line {
    \fontsize #2
    \fromproperty #'page:page-number-string
    \null
  }
}
global = {
  \key c \major
  \time 4/4
  \partial 8
}
flute = \relative c''' {
  \global
  g8 c4 b8 c d4 e8 d
  c4 r8 g16\p a b8 c d b
  c4 g e r
  % 4
  e2 f2 e4 r8 c e4 a8 g f4 e8 d c4 r8 c
  % 7
  a'4 g8 f e4 d8 e c4\f g'8 a b4\fermata r8 g\p
  % 9
  c2 d2 e4 r8 c b4 b8 c a4 g8( f) e4 r8 e
  % 12
  f4 a8 g f4 e8( d) c4 b c r8
}
soprano = \relative c'' {
  \global
  \autoBeamOff
  r8 R1*2
  r2 r4 r8 g
  % 4
  c4 b8 c d4 e8[ d] c4 r8 e g4 f8 e d4 c8( b) a4 r8 a
  % 7
  f'4 e8 d c4 b8 c r2 r4\fermata r8 g
  % 9
  e'4 e8 e f4 e8[ d] c4 r8 c d4 d8 e f4 e8( d) c4 r8 g
  % 12
  a4 c8 b a4 g8( f) e4 d( c) r8
}
% ſ ﬅ ß: the old print's letters, as the words are written below
verse = \lyricmode {
  Der Mond iﬅ auf -- ge -- gan -- gen,
  die gold -- nen Stern -- lein pran -- gen
  am Him -- mel hell und klar; __ _
  der Wald ﬅeht ſchwarz und ſchwei -- get,
  und aus den Wie -- ſen ﬅei -- get
  der wei -- ße Ne -- bel wun -- der -- bar.
}
continuo = \relative c {
  \global
  r8 c4 e g e f d g g,
  % 3
  c4 e8 f g4 g, e'4 d c b c r8 c e4 c
  % 6
  f4 g8 g, a4 r8 a d4 e8 f g4 g, c4 e8 f g4\fermata r8 g
  % 9
  c,4 c'
  <<
    { b4 }
    \context Ossia
    \with
    {
      \omit TimeSignature
      alignBelowContext = #"bc"
      \magnifyStaff #2/3
      firstClef = ##f
      \clef bass
    }
    {
      \once \override TextScript.Y-offset = #-1
      a4*1/4^\markup { \fontsize #2 "Orig." } \stopStaff
    }
  >>
  a4
  % 10
  f4 r8 f g4 e
  \shape #'((0 . 1) (1 . 1.6) (2 . 1.6) (3 . 1)) Slur
  f4( g) c,4 r8 c'
  d,2~ d4-! g,4
  c4 g, c r8
  \jump \markup { \fontsize #2 "Da Capo." } \bar "||"
}
figures = \figuremode {
  \global
  s8 s1 s2 <6 4>8 <5 3> <7>4
  s1 <6>4 s2 <6>4 s1
  s4 <7>8 <7> s2
  s4 <6\\>8 <6> <6 4>8 <5 3> <7>4
}
flutePart = \new Staff \with {
  instrumentName = ""
  \override VerticalAxisGroup.default-staff-staff-spacing =
  #'((basic-distance . 0)(padding . 8 )) % room between flute and voice
} { \clef french \flute }
sopranoPart = \new Staff \with {
  instrumentName = ""
} { \clef treble \soprano }
\addlyrics { \verse }
continuoPart = \new Staff = "bc"
\with {
  implicitBassFigures = #'(0)
  \override VerticalAxisGroup.default-staff-staff-spacing =
  #'((basic-distance . 0)(padding . 1 )) % room for the ossia
}
{ \clef bass << \continuo \figures >> }
\score {
  <<
    \flutePart
    \sopranoPart
    \continuoPart
  >>
  \layout {
    \context {
      \Score
      \override StaffSymbol.line-thickness = #1.4
      \override Slur.thickness = #1.8
      \override Stem.thickness = #1.4
      \override BarNumber.X-offset = #1.2
      \override BarNumber.font-size = #-1
      \override LyricText.font-size = #1
      figuredBassPlusDirection = #RIGHT
      \override BassFigure.font-size = #-1
      \override NoteHead.style = #'baroque
    }
    \context {
      \Staff
      \consists Custos_engraver
    }
    \context {
      \Score
      \accepts "Ossia"
      \override VerticalAxisGroup.default-staff-staff-spacing =
      #'((basic-distance . 0)
         (padding . 0) ; the ossia's own room
         )
    }
    \context {
      \Staff
      \name "Ossia"
      alignBelowContext = #"bc"
      \alias "Staff"
      \omit TimeSignature
      \magnifyStaff #2/3
      firstClef = ##f
    }
  }
}