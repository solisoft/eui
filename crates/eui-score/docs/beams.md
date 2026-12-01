# Where a beam goes

A functional spec for `src/beam_placement.rs` (score #1111), written from
engraving practice — the rules of thumb found in the engraving handbooks
(Gould, *Behind Bars*; Ross, *The Art of Music Engraving*) and in good
hand-engraved editions — in our own words. It says what a placed beam must
look like; the code is one way of getting there, and its numbers are ours,
tuned against the score gallery.

Units are staff spaces. Heights are measured **upwards**; a staff's five
lines sit at whole spaces. "The beam's height" at a stem means the middle
of its *outermost* beam (the one furthest from the note heads).

## 1. What a beam is asked to do

A beam replaces the flags of a group of short notes. A reader takes in its
slant before its notes: the slant says "this group goes up", "goes down",
or "stays put". So the beam must

1. **slant the way the music goes**, but less than the notes do;
2. **leave every stem long enough** to read the note, and none absurdly long;
3. **meet the staff lines cleanly** at its ends, without slivers of white;
4. **keep clear** of anything else between its ends: other voices' heads,
   accidentals, stems, flags, clefs, other beams.

When these pull apart, the order of importance is: no stem too short, keep
clear, the slant's direction, clean ends, the slant's size, comfortable
stem lengths.

## 2. Stems

* **Comfortable length.** An unbeamed stem is about an octave long:
  3½ spaces from the head's centre to the tip. A beamed stem reads a little
  shorter, the beam's weight finishing it: 3¼ spaces to the beam's outer
  edge under one beam. Every further beam needs a little more — a quarter
  space for the second and for the third, half a space for each beyond — so
  the stem between the head and the innermost beam does not shrink to
  nothing.
* **The note nearest the beam** sets the beam's height more than the
  others: a stem shorter than comfortable is a larger fault than one
  longer, so a slanted beam leaves its shortest stem about comfortable and
  lengthens the others.
* **Notes far from the middle.** A note off the staff, its stem pointing
  into it, has a stem that reaches the middle line at least. Under several
  beams, the innermost beam should reach the staff (it should not hang in
  the air outside the outer line).
* **Shortest acceptable.** From the head's centre to the outer edge of the
  outermost beam: 2½ spaces under one beam, 2¾ under two, 3¼ under three,
  half a space more for each further beam. Shorter than that is a fault, to
  be accepted only when nothing else is possible.
* A stem a little longer than comfortable is a small fault; a stem shorter
  than comfortable is a larger one (twice as bad, space for space).
* Small notes (grace notes, cue notes) scale every length by their size.

## 3. Slant

* **Direction.** Decided by the first and the last notes of the group:
  higher last note, rising beam; lower, falling; same, flat.
* **Flat beams.** A beam is flat when
  - the outer notes are the same pitch;
  - an inner note pushes towards the beam beyond both outer notes (a
    "concave" group: the beam would otherwise squeeze that inner stem);
  - the score asks for it (`\override Beam.damping = #+inf.0`).
* **Amount.** About half the vertical distance between the outer notes'
  heads (but see §7 for notes whose stems are stretched to the middle line): a second slants a quarter space, a third half a space, a fourth
  three quarters, a fifth a full space. Never more than a ceiling that grows
  with the beam's horizontal length: about a space for two close notes, up
  to two spaces for a long group. Steeper than that reads as a ski slope.
* A slant steeper than the ideal is worse than one flatter than it. A slant
  in the wrong direction is very bad; a flat beam where a very small slant
  (a second's quarter space) was wanted is only a small fault — smaller than
  doubling that small slant, which is what the staff lines often force on a
  short beam.
* `\override Beam.damping = #d` divides the slant by `d`.
* `\override Beam.positions` overrides everything (handled by the caller).

## 4. Meeting the staff lines

Inside the staff, a beam's end must take one of a few positions against
the lines (practice calls them):

* **straddle** — the beam centred on a line;
* **sit** — the beam resting on a line, its lower edge covering the line;
* **hang** — the beam hanging from a line, its upper edge covering it;
* **in the space** — centred between two lines.

What must never happen is a **thin white wedge or slit**: a beam edge that
runs just beside a line, leaving a sliver of paper narrower than about a
quarter space between ink and line. At a beam's end every beam of the stack
(not just the outermost) is checked against every line.

A **flat** beam inside the staff does not sit in the middle of a space: it
straddles, sits or hangs.

Outside the staff the same positions are used, so beams in a passage keep a
consistent look, though no line is there to trouble them.

## 5. Keeping clear

What stands between a beam's ends and does not belong to it — another
voice's heads, accidentals and stems, an unbeamed note's flag, a clef, key or
metre change in the middle of the bar, another voice's beam — is handed in
as boxes. A beam wants half a space of white between itself (its whole stack)
and each box. Getting closer costs more the closer it gets; crossing is
very bad — and equally bad however deep, so that a beam that cannot avoid
crossing one thing (another voice's stem, which runs on and on) is still
free to clear the rest (that stem's head and flag). A stem that belongs to another beam is a softer obstacle (the eye
forgives a beam drawn across a beamed stem far more than across a head).

A beam is moved away from its own note heads to clear an obstacle — its
stems become longer, never shorter, than without the obstacle. It goes up
to five spaces further; past that it stays where it is least bad.

## 6. Kneed beams

When stems go both ways (a knee, usually across two staves), the beam runs
between the two groups of heads:

* each side's stems are as comfortable as can be, so the beam lies half way
  between where the up-stems and the down-stems would like it;
* the slant follows the contour shared by both sides — each side's own rise,
  pooled — at half its size, like any beam;
* every stem keeps its shortest acceptable length on its own side;
* the lines of every staff it spans count for the wedge rule;
* a slant away from the ideal costs more than in a single staff, because a
  kneed beam's slant is read against two staves at once.

## 7. Two notes far out

Notes outside the staff whose stems are stretched to the middle line would
get a flat beam if only the stems decided, and a beam slanted as much as
the notes would push the far stems well past the middle line. So the slant
still comes from the notes (§3), but no more than the stretched stems' own
ends slant, and at least a slight half-space-or-less tilt: such a group
still shows the way it goes, nearly flat.

## 8. What the tests hold

* Every beam end is on one of the positions of §4.
* No stem is shorter than §2's shortest acceptable length.
* Rising notes rise, falling notes fall, equal outer notes and concave
  groups are flat, all less steep than the notes.
* `Beam.damping` and `Beam.positions` overrides work.
* A beam moved for an obstacle clears it by half a space, and lengthens,
  never shortens, its stems; an obstacle far away changes nothing.
* A kneed beam lies between its two staves' notes and follows their rise.
