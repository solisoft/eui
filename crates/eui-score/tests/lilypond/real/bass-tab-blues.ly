\version "2.24.4"
\language "english"

\header {
  title = "Walking Blues in B flat"
  composer = "written for the engraver's tests"
}

\paper {
  % room for the group's name
  indent = 30\mm
}

global = {
  \key bf \major
  \time 4/4
}

changes = \chordmode {
  \global
  % twice round the twelve bars
  bf1:7 ef:7 bf:7 s
  ef:7 e:dim bf:7 g:7
  c:m7 f:7
  bf2:7 g:7 c:m7 f:7
  bf1:7 ef:7 bf:7 s
  ef:7 e:dim bf:7 g:7
  c:m7 f:7
  bf2:7 g:7 c:m7 f:7
}

walkingBass = \relative c, {
  \global
  % first chorus: walking
  \acciaccatura a8 bf4 d f \acciaccatura fs8 g4
  ef4 g bf c
  d4 c bf af
  g4 \tuplet 3/2 { f8 e ef } d4 r8 bf8
  ef4 bf' df c
  e,,4 e' g bf
  bf,4 d f af
  g4 b d f
  c4 ef g bf
  a4 f ef c
  bf4 d g, b
  c4 ef f a \bar "||"
  \break
  % second chorus: a little busier
  bf,,4 r8 bf~ 8 d f af
  g8 ef r4 \xNote ef4 g8 bf
  d'8 c bf af g f ef d
  \harmonicNote <d f>8.~ \harmonicNote q16 r4 r2
  ef,4 g bf df
  e4 df bf g
  f4 \tuplet 3/2 { f8 g af } bf4 r16fs g8
  g4 b! d f
  ef4 d c g
  f4 a c ef
  d4 bf b d
  c4 g f a \bar "||"
  <bf f' af>1 \bar "|."
}

chordsPart = \new ChordNames \changes

bassPart = \new StaffGroup \with {
  systemStartDelimiter = #'SystemStartSquare
  \consists "Instrument_name_engraver"
  instrumentName = "Electric bass"
} <<
  \new Staff \with {
    midiInstrument = "electric bass (finger)"
  } { \clef bass \transposition c \transpose c c' \walkingBass }
  \new TabStaff \with {
    stringTunings = #bass-tuning
    midiInstrument = "electric bass (finger)"
  } \walkingBass
>>

\score {
  <<
    \chordsPart
    \bassPart
  >>
  \layout { }
  \midi {
    \tempo 4 = 120
  }
}
