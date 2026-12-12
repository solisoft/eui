# The counter: the same handler contract as any LiveView component.
def counter(event_data)
  event = event_data["event"]
  state = event_data["state"]
  count = state["count"] ?? 0

  if event == "increment"
    {"count": count + 1}
  elsif event == "decrement"
    {"count": count - 1}
  else
    {"count": count}
  end
end

# Spec 06 §1.1: the smallest thing that needs time to pass.
#
# The node carries a `wake` of 100 ms and a `wake` handler, so the client
# sends one event every 100 ms for as long as both are there — nobody
# clicks anything. It is what a progress bar for a player on another
# machine, or a job somewhere, is made of.
def clock(event_data)
  state = event_data["state"]
  ticks = state["ticks"] ?? 0
  event_data["event"] == "tick" ? {"ticks": ticks + 1} : {"ticks": ticks}
end

def clock_view(state)
  ticks = state["ticks"] ?? 0
  face = column(
    {
      "pad": 6,
      "gap": 2,
      "bg": "surface.base"
    },
    [
      text(
        "Ticks",
        {"size": 1, "fg": "text.muted"}
      ),
      text(
        str(ticks),
        {
          "size": 6,
          "weight": "bold",
          "fg": "text.default"
        }
      )
    ]
  )
  face["p"] = {"wake": 100}
  face["on"] = {"wake": "tick"}
  with_state({"ticks": ticks}, face)
end

# Spec 01 §4, on purpose: a view that cannot be encoded.
#
# `nope` is not an event kind the protocol has, so the server cannot turn
# this tree into ops. It exists so the end-to-end suite can check what
# happens next — the session ends with the reason and the window says so,
# rather than freezing on the last frame it was given.
def broken(event_data)
  event_data["state"] ?? {}
end

def broken_view(state)
  face = text("This view names an event that does not exist", {"size": 2})
  face["on"] = {"nope": "never"}
  column({"pad": 6}, [face])
end

# The view: state in, node tree out. Plain data; the server does the rest.
def counter_view(state)
  count = state["count"] ?? 0
  with_state({"count": count}, column(
    {
      "pad": 6,
      "gap": 4,
      "align": "start",
      "bg": "surface.base"
    },
    [
      text(
        "Counter",
        {"size": 4, "weight": "semibold"}
      ),
      keyed("value", text(
        count.to_s,
        {"size": 7, "weight": "bold"}
      )),
      row(
        {"gap": 2},
        [button("−", "decrement"), local_button("+", "state.count += 1; value.text = str(state.count)", "increment")]
      ),
      text(
        "− is a round trip; + updates locally, then tells Soli.",
        {"fg": "text.muted", "size": 1}
      )
    ]
  ))
end

# ------------------------------------------------------------------- todo
# A list with keyed rows, a text field, and checkboxes. A click on a row's
# checkbox arrives with params["props"]["id"], because the server keeps the
# tree it sent and attaches the clicked node's props.

def toggle_item(items, id)
  items.map(fn(it) { it["id"] == id ? {
    "id": it["id"],
    "title": it["title"],
    "done": !it["done"]
  } : it })
end

def without_item(items, id)
  items.filter(fn(it) { it["id"] != id })
end

def pending_items(items)
  items.filter(fn(it) { !it["done"] })
end

def todo(event_data)
  event = event_data["event"]
  params = event_data["params"]
  state = event_data["state"]
  items = state["items"] ?? [
    {
      "id": 1,
      "title": "Write the spec",
      "done": true
    },
    {
      "id": 2,
      "title": "Build the client",
      "done": true
    },
    {
      "id": 3,
      "title": "Ship the counter through Soli",
      "done": false
    }
  ]
  draft = state["draft"] ?? ""
  next_id = state["next_id"] ?? 4

  match event {
    "draft" => {
      "items": items,
      "draft": params["payload"],
      "next_id": next_id
    },
    "add" => add_item(items, draft, next_id),
    "toggle" => {
      "items": toggle_item(items, params["props"]["id"]),
      "draft": draft,
      "next_id": next_id
    },
    "remove" => {
      "items": without_item(items, params["props"]["id"]),
      "draft": draft,
      "next_id": next_id
    },
    "clear_done" => {
      "items": pending_items(items),
      "draft": draft,
      "next_id": next_id
    },
    _ => {
      "items": items,
      "draft": draft,
      "next_id": next_id
    },
  }
end

def add_item(items, draft, next_id)
  if draft.blank?
    return {
      "items": items,
      "draft": draft,
      "next_id": next_id
    }
  end

  {
    "items": items.concat([{
      "id": next_id,
      "title": draft,
      "done": false
    }]),
    "draft": "",
    "next_id": next_id + 1
  }
end

# One todo row: checkbox, then a remove button; both carry the item's id.
def todo_row(it)
  # An icon button is announced by its name, not by the character it draws:
  # "Remove Write the spec", rather than "×".
  remove = icon_button("×", "remove", {"id": it["id"]}, {
    "tone": "ghost",
    "icon": "close",
    "name": "Remove " + it["title"]
  })
  keyed(it["id"], row(
    {
      "gap": 3,
      "align": "center",
      "pad": [1, 0, 1, 0]
    },
    [checkbox(it["title"], it["done"], "toggle", {"id": it["id"]}), spacer(), remove]
  ))
end

def todo_view(state)
  items = state["items"] ?? []
  draft = state["draft"] ?? ""
  remaining = items.filter(fn(it) { !it["done"] }).length()
  column(
    {
      "pad": 6,
      "gap": 4,
      "bg": "surface.base"
    },
    [
      row(
        {"gap": 3, "align": "center"},
        [avatar("public/images/avatar.png", 32), h1("Todo")]
      ),
      row({"gap": 2}, [
        {
          "k": "input",
          "t": draft,
          "s": {
            "grow": 1,
            "pad": [2, 3, 2, 3],
            "border": 1,
            "border_color": "border.default",
            "radius": 2
          },
          "on": {"change": "draft", "submit": "add"}
        },
        button("Add", "add")
      ]),
      column({"gap": 0}, items.map(fn(it) { todo_row(it) })),
      row(
        {"gap": 3, "align": "center"},
        [muted(remaining.to_s + " left"), spacer(), secondary_button("Clear done", "clear_done")]
      )
    ]
  )
end

# ------------------------------------------------------------------ table
# Ten thousand keyed rows in a virtualised list; sorting is a permutation of
# keys, so the diff is moves.

def table(event_data)
  event = event_data["event"]
  state = event_data["state"]
  order = state["order"] ?? "asc"
  order = order == "asc" ? "desc" : "asc" if event == "sort"
  {"order": order}
end

def table_view(state)
  order = state["order"] ?? "asc"
  widths = [90, 160, 90, 90]
  ids = range(0, 10000)
  ids = ids.reverse() if order == "desc"
  rows = ids.map(fn(i) {
    table_row(i, [
      "FA-" + i.to_s,
      "Client " + (i % 37).to_s + " SARL",
      i % 3 == 0 ? "Paid" : "Open",
      (100 + i * 37).to_s + " €"
    ], widths, {"dense": true})
  })
  column(
    {
      "pad": 6,
      "gap": 3,
      "bg": "surface.base"
    },
    [
      row(
        {"gap": 3, "align": "center"},
        [
          h1("Invoices"),
          badge("10 000 rows", "info"),
          spacer(),
          secondary_button(order == "asc" ? "Sort ↓" : "Sort ↑", "sort")
        ]
      ),
      table_header(["Reference", "Client", "Status", "Amount"], widths),
      # A dense row: 4 px above and below a 20 px line of `text-sm`, and its
      # one-pixel rule. The list lays rows out at this pitch, so it is the
      # row's height and not a guess at it.
      list({"height": 400}, 29, rows)
    ]
  )
end

# ---------------------------------------------------------------- gallery
# One page with every catalogue widget, driven by a handful of state keys, so
# the whole catalogue is exercised by one mount and a few clicks.

# The gallery's sound: one chime, played by a button, with a pair of
# meters following it.
#
# The node carries what it should be doing; the client owns the clock and
# says when it ended (EUI spec 03 §7). It also says how loud it is, four
# times a second, which is what makes these move: `level` carries the
# loudest the sound has been since the last one, so the attack of a chime
# registers even though nothing here samples anything.
#
# It loops while it plays, because a meter that gets one and a half
# seconds to move is a screenshot. The `ended` handler stays: a looping
# source never sends one, and the day this stops looping it matters again.
def gallery_sound(state)
  playing = state["sound"] ?? false
  reading = state["vu"] ?? [0, 0]
  hold = state["vu_peak"] ?? [-1, -1]
  column({"gap": 3}, [
    audio("public/sounds/chime.wav", {
      "playing": playing,
      "volume": 80,
      "loop": playing
    }, {"ended": "sound_ended", "level": "sound_level"}),
    row(
      {"gap": 3, "align": "center"},
      [
        button(playing ? "Stop" : "Play a chime", "sound"),
        muted(playing ? "playing…" : "1.6 s, decoded and mixed by the client")
      ]
    ),
    row({"gap": 5, "align": "end", "wrap": "wrap"}, [
      restyle(vu_meter(reading, {"peak": hold, "label": "Chime"}), {"width": 240}),
      vu_meter(reading, {"axis": "v", "peak": hold, "label": "Chime"})
    ])
  ])
end

# Play or stop, and put the meters back at rest on the way out.
#
# The client sends one last zero when a sound stops (03 §7), so the bars
# would fall on their own — but only on the next tick, and a meter still
# lit a quarter of a second after the button said Stop looks like a bug
# rather than like ballistics. The reading is the client's; the resting
# state is the application's.
def gallery_sound_toggle(state)
  on = !(state["sound"] ?? false)
  set_key(set_key(set_key(state, "sound", on), "vu", [0, 0]), "vu_peak", [-1, -1])
end

# How fast a peak-hold marker falls, in points of the scale per reading.
# Four readings a second, so this is about a second and a half from the
# top to the floor — slow enough to read the loudest moment after it has
# gone, which is the entire job of the marker.
VU_FALL = 4

# What arrives four times a second: `[left, right]`, each the loudest that
# channel has been since the last one.
#
# The bars are that number. The markers are the slower thing above them: a
# marker that never fell would climb to the loudest moment of the session
# and stay there, so each one holds the reading or falls by `VU_FALL`,
# whichever is higher. That is the decay a deck did in a capacitor, and it
# belongs here rather than in the client — the reading is a measurement,
# the falling is a decision about how to show it.
def gallery_sound_level(state, params)
  said = params["payload"] ?? [0, 0]
  now = [said[0] ?? 0, said[1] ?? 0]
  was = state["vu_peak"] ?? [-1, -1]
  held = range(0, 2).map(fn(i) {
    fell = (was[i] ?? -1) - VU_FALL
    now[i] > fell ? now[i] : fell
  })
  set_key(set_key(state, "vu", now), "vu_peak", held)
end

# The gallery's moving picture: a loop the client decodes and plays. The
# node says what it should be doing; the client owns the clock.
def gallery_video(state)
  playing = state["video"] ?? false
  column({"gap": 2}, [
    video("public/video/pulse.gif", {
      "playing": playing,
      "loop": false,
      "position": state["video_seek"] ?? 0
    }, {
      "width": 320,
      "height": 180,
      "radius": 3
    }, {"time_update": "video_time", "ended": "video_done"}),
    row(
      {"gap": 3, "align": "center"},
      [
        media_button(playing, "video", {}),
        media_scrubber(200, state["video_at"] ?? 0, 1440, "video_scrub", {"w": 200}),
        muted(media_clock(state["video_at"] ?? 0) + " / 0:01")
      ]
    )
  ])
end

def gallery_invoices
  [
    {
      "id": "FA-1001",
      "ref": "FA-1001",
      "client": "Ada SARL",
      "status": "Open",
      "amount": "137 €"
    },
    {
      "id": "FA-1002",
      "ref": "FA-1002",
      "client": "Grace Ltd",
      "status": "Paid",
      "amount": "412 €"
    },
    {
      "id": "FA-1003",
      "ref": "FA-1003",
      "client": "Linus GmbH",
      "status": "Open",
      "amount": "850 €"
    },
    {
      "id": "FA-1004",
      "ref": "FA-1004",
      "client": "Margaret SA",
      "status": "Paid",
      "amount": "112 €"
    },
    {
      "id": "FA-1005",
      "ref": "FA-1005",
      "client": "Dennis BV",
      "status": "Open",
      "amount": "920 €"
    },
    {
      "id": "FA-1006",
      "ref": "FA-1006",
      "client": "Barbara LLC",
      "status": "Paid",
      "amount": "256 €"
    },
    {
      "id": "FA-1007",
      "ref": "FA-1007",
      "client": "Ken SAS",
      "status": "Open",
      "amount": "640 €"
    },
    {
      "id": "FA-1008",
      "ref": "FA-1008",
      "client": "Radia Inc",
      "status": "Paid",
      "amount": "318 €"
    }
  ]
end

def gallery_grid_columns
  [
    {
      "id": "ref",
      "label": "Ref",
      "width": 80
    },
    {
      "id": "client",
      "label": "Client",
      "width": 120
    },
    {
      "id": "status",
      "label": "Status",
      "width": 88,
      "align": "center",
      "options": ["Open", "Paid"]
    },
    {
      "id": "amount",
      "label": "Amount",
      "width": 80,
      "align": "end"
    }
  ]
end

def gallery_grid_col_editable(id)
  for col in gallery_grid_columns()
    return grid_col_editable(col) if col["id"] == id
  end

  true
end

def gallery_grid_col_options(id)
  for col in gallery_grid_columns()
    return col["options"] ?? [] if col["id"] == id
  end

  []
end

def gallery_grid_visible_columns(width)
  cols = gallery_grid_columns()
  return cols.filter(fn(c) { ["ref", "amount"].includes?(c["id"]) }) unless bp_min(width, "sm")
  return cols.filter(fn(c) { c["id"] != "client" }) unless bp_min(width, "md")

  cols
end

def gallery_grid_write(state, row_id, col, value)
  for record in state["grid_rows"]
    record[col] = value if record["id"] == row_id
  end
  state
end

def gallery_grid_caption(state)
  rows = state["grid_rows"]
  first = rows.length() > 0 ? rows[0]["id"] : ""
  if state["grid_row"].present?
    line = state["grid_row"] + " · " + state["grid_col"]
    return state["grid_edit"] == true ? line + " · editing" : line
  end

  first + " first"
end

def gallery_grid_select(state, params)
  props = params["props"] ?? {}
  kind = params["kind"]
  if props["value"].present? && props["col"].present?
    gallery_grid_write(state, props["row"], props["col"], props["value"])
    state["grid_edit"] = false
    state["grid_menu"] = false
    return state
  end

  if kind == "blur" || kind == "submit"
    state["grid_edit"] = false
    state["grid_menu"] = false
    return state
  end

  row_id = props["row"]
  col = props["col"]
  same = state["grid_row"] == row_id && state["grid_col"] == col
  choices = gallery_grid_col_options(col)
  state["grid_row"] = row_id
  state["grid_col"] = col
  if same && gallery_grid_col_editable(col)
    if choices.length() > 0
      if state["grid_edit"] == true
        state["grid_menu"] = state["grid_menu"] == true ? false : true
      else
        state["grid_edit"] = true
        state["grid_menu"] = true
      end
    else
      state["grid_edit"] = true
      state["grid_menu"] = false
    end
  else
    state["grid_edit"] = false
    state["grid_menu"] = false
  end
  state
end

def gallery_grid_change(state, params)
  value = params["payload"]
  return state if value.nil?

  props = params["props"] ?? {}
  row_id = props["row"]
  col = props["col"]
  for record in state["grid_rows"]
    record[col] = value if record["id"] == row_id
  end
  # Stay in edit: Enter sends change then submit, and validate runs
  # against the tree *after* each handler. Leaving here would replace
  # the input before submit arrives (error 300).
  state
end

def gallery_grid_sort(state, col)
  dir = "asc"
  dir = "desc" if state["grid_sort"] == col && state["grid_dir"] == "asc"
  state["grid_sort"] = col
  state["grid_dir"] = dir
  state["grid_rows"] = grid_sort_rows(state["grid_rows"], col, dir)
  state
end

def gallery_grid_key(state, params)
  key = params["payload"][0]
  return state if state["grid_row"].blank?

  if key == "Enter" || key == "F2"
    state["grid_edit"] = gallery_grid_col_editable(state["grid_col"])
    state["grid_menu"] = gallery_grid_col_options(state["grid_col"]).length() > 0
    return state
  end

  delta = 0
  delta = 1 if key == "ArrowRight"
  delta = -1 if key == "ArrowLeft"
  return state if delta == 0

  col_ids = ["ref", "client", "status", "amount"]
  at = 0
  i = 0
  for cid in col_ids
    at = i if cid == state["grid_col"]
    i = i + 1
  end
  at = at + delta
  at = 0 if at < 0
  at = 3 if at > 3
  state["grid_col"] = col_ids[at]
  state["grid_edit"] = false
  state["grid_menu"] = false
  state
end

def set_key(state, key, value)
  state[key] = value
  state
end

# The client owns the track; this owns the value.
#
# One event carries the whole of it now. The client resolves the press, the
# hold and the thumb, and sends a `change` only when the quantised value has
# moved -- so what arrives is the number, not a pointer offset to invert
# against a width this side only thought it knew.
#
# It is still not believed. 06 §4 has the server re-derive everything it is
# told, and the clamp is that.
def set_slider(state, params)
  at = int(params["payload"] ?? 0)
  at = 0 if at < 0
  at = 100 if at > 100
  set_key(state, "slider", at)
end

def pick_range(state, iso)
  if state["range_start"].blank? || state["range_end"].present?
    state["range_start"] = iso
    state["range_end"] = ""
  elsif iso < state["range_start"]
    state["range_end"] = state["range_start"]
    state["range_start"] = iso
  else
    state["range_end"] = iso
  end
  state
end

def toggle_id(ids, id)
  return ids.filter(fn(x) { x != id }) if ids.includes?(id)

  ids.concat([id])
end

# One photograph, encoded three ways — the three formats a picture may
# arrive in (03 §1). The client tells them apart by their first bytes; the
# server only ever sends a hash. Showing the same image three times is the
# point: identical output, and the byte counts underneath are the whole
# argument for choosing between them.
def gallery_picture_card(label, src, weight, wide)
  column(
    {"gap": 1, "grow": 1, "basis": wide ? 200 : "100%", "min_width": 160},
    [
      {
        "k": "image",
        "p": {"src": src},
        "s": {"width": "100%", "height": 132, "radius": 2, "overflow": "clip"}
      },
      row({"gap": 2, "align": "center"}, [
        text(label, {"weight": "semibold", "size": 1, "grow": 1}),
        muted(weight)
      ])
    ]
  )
end

def gallery_pictures(wide)
  column({"gap": 2}, [
    row(
      {"gap": 3, "wrap": "wrap", "align": "start"},
      [
        gallery_picture_card("PNG", "public/images/formats/sample.png", "472 KB", wide),
        gallery_picture_card("JPEG", "public/images/formats/sample.jpg", "72 KB", wide),
        gallery_picture_card("WebP", "public/images/formats/sample.webp", "60 KB", wide)
      ]
    ),
    muted("The same photograph, decoded from three formats by the client.")
  ])
end

# The viewer, with the editor's tokeniser doing the colouring: one text
# node carrying a `spans` prop, so the code stays a single run and its
# lines stay level with the gutter counting them.
def gallery_code_viewer
  source = "# Revenue, as this company counts it: invoiced lines, less credit\n# notes, in the period the invoice was issued in — not the order.\ndef revenue(period)\n  lines = Invoice.issued_in(period).lines()\n  net = lines.sum(fn(l) { l.qty * l.unit })\n  net - credit_notes(period)\nend\n\ndef credit_notes(period)\n  CreditNote.issued_in(period).sum(fn(c) { c.total })\nend\n\nrevenue(\"2026-09\")"
  code_viewer(source, {"line_numbers": true, "spans": code_spans(source)})
end

# A page of documentation, rendered from markdown by `eui_builders_markdown.sl`.
# The sample exercises what this project's own docs actually lean on: a lot
# of inline code, tables, and the occasional fence.
# The editor, in a card. It is the `editor` component's own code — the same
# buffer in the session's state, the same round trip per keystroke, the same
# tokeniser — told to name the three handlers the gallery answers to and to
# stop after twelve lines. What it opens is a sample, not a file: a gallery
# card that could rewrite the application it is in would be a different kind
# of demonstration.
def gallery_editor_lines
  sample = "# The rule every quote is priced by. Type in it: every keystroke is\n# a round trip — the client sends `key_down`, the server edits the\n# buffer and sends back the line that changed and the cursor that\n# moved. Nothing here is a text widget: the gutter, the colours and\n# the caret are the view's, and the highlighting happened on the server.\ndef price(quote)\n  base = quote.part.list_price * quote.qty\n  quote.tier == \"Gold\" ? base * 0.88 : base\nend\n\nreprice(all)"
  sample.split("\n")
end

def gallery_editor_state(state)
  seat = state["ed"] ?? {}
  # Seeded on the first look rather than in `gallery_defaults`, so the sample
  # is split once a session and not once an event. Without a buffer of its
  # own `ed_defaults` would go and read the editor's source file.
  seat = {
    "lines": gallery_editor_lines(),
    "name": "sample.sl",
    "message": "A sample, not a file. Nothing is written anywhere."
  } if seat["lines"].nil?
  seat["viewport"] = state["viewport"] ?? {}
  ed_defaults(seat)
end

def gallery_editor_reset(state)
  seat = gallery_editor_state(state)
  seat["lines"] = gallery_editor_lines()
  seat["row"] = 0
  seat["col"] = 0
  seat["dirty"] = false
  seat["message"] = "Back to the sample."
  seat
end

def gallery_editor(state)
  # No frame of its own any more: `ed_panel` carries the border, the radius
  # and the clipping now, so that an editor is outlined wherever it is put
  # rather than wherever somebody remembered to wrap one. Two of them drew
  # two rules a pixel apart.
  frame = ed_panel(
    gallery_editor_state(state),
    {"key": "ed_key", "click": "ed_click", "reload": "ed_reload", "lines": 12, "clean": "unchanged"}
  )
  card(
    {"gap": 3, "width": "100%"},
    [
      row(
        {"gap": 3, "align": "center", "width": "100%"},
        [text("Pricing rule", {"weight": "bold", "grow": 1}), badge("runs on every quote", "info")]
      ),
      frame
    ]
  )
end

def gallery_markdown
  doc = "## Month end, in nine steps\n\nThe close is **the fourth working day**. Nothing below is automatic; the\nchecklist is the record that somebody did it.\n\n| Step | Owner | Cut-off |\n|---|---|---|\n| Post the last goods receipt | Warehouse | D-1, 18:00 |\n| Reconcile stock movements | Nightly job | D, 03:00 |\n| Issue outstanding invoices | Billing | D, 12:00 |\n\n- A period that is reopened is reported to the auditor, every time.\n- Rebates are accrued against the quarter, not the month they land in.\n\n> Anything unreconciled at D+2 goes to the controller, not into the close.\n\n```\nsoli jobs run close --period 2026-09\n```\n"
  card({"gap": 3}, [markdown(doc, {"highlight": code_spans})])
end

# The document, in a dialog wide enough to read it in. Only ever built
# through `lazy`, so `markdown_file` — and the parse behind it — happens on
# the click that opens this and never before.
def gallery_doc(state)
  # The document as a windowed list, 04 §7.1: the client holds a height
  # for every block and lays out the ones in view, so opening a page costs
  # a window of blocks however long the page is. `doc_window` is what the
  # client last asked for; the rows it names are the only ones built.
  # The dialog takes the window it is in: as wide as 860 when there is
  # room, the window less a margin when there is not, and as tall as the
  # window leaves once the title and the Close row have had theirs. The
  # rows are guessed at the width they will be laid out in.
  doc_vw = (state["viewport"] ?? {})["width"] ?? 1280
  doc_vh = (state["viewport"] ?? {})["height"] ?? 800
  doc_width = doc_vw - 32 < 860 ? doc_vw - 32 : 860
  doc_width = 320 if doc_width < 320
  doc_height = doc_vh - 200
  doc_height = 240 if doc_height < 240
  # And no taller than a page one can read: a dialog that took a tall
  # window whole would be a wall of text with a Close button under it.
  doc_height = 720 if doc_height > 720
  doc = md_doc_rows("app/docs/components.md", doc_width - 60, code_spans, "editor")
  doc_count = doc["rows"].length()
  doc_window = state["doc_window"] ?? [0, 24]
  doc_first = doc_window[0] ?? 0
  doc_last = doc_window[1] ?? 24
  doc_last = doc_count - 1 if doc_last > doc_count - 1
  # Each block rides in a box that names its row. A box, not the block:
  # a divider is an inert kind and may carry nothing, not even a prop, and
  # the cached block is shared by every window that shows it.
  doc_rows = doc_first > doc_last ? [] : range(doc_first, doc_last + 1).map(fn(i) {
    {"k": "box", "s": {"display": "column", "width": "100%"}, "p": {"row": i}, "c": [doc["rows"][i]]}
  })
  dialog(
    "EUI components",
    [list_window({"grow": 1, "max_height": doc_height, "gap": 3}, 24, doc_count, doc["heights"], doc_rows, "doc_window")],
    [{
      "k": "box",
      "s": {"display": "row", "justify": "center", "align": "center", "pad": [2, 4, 2, 4], "min_width": 44, "bg": "accent.base", "fg": "accent.on", "border": 1, "radius": 2, "cursor": "pointer"},
      "p": {"id": "doc"},
      "on": {"click": "lazy_close"},
      "c": [text("Close", {"weight": "semibold"})]
    }],
    {"width": doc_width, "on_close": "lazy_close", "props": {"id": "doc"}}
  )
end

# A split whose panels answer their own width, not the window's. The outer
# divider is vertical; the left panel holds a second, horizontal one. Each
# panel is built by a function of its own extent in pixels, so `bp_min` here
# reads the panel and not the viewport — which is the whole point of handing
# the size back to the caller.
# The container's own width, wanted in two places: the view, which lays the
# split out, and the handler, which turns a pointer position into a fraction.
# One function, so a drag can never be measured against a width the view did
# not use.
# The width a card's content actually gets: the window, less the rail, less
# the page's padding, less the card's own.
#
# Two things on this page are laid out at a size the *server* chose rather
# than at one the layout hands them — a canvas, and a split pane — so both
# ask this, and getting it wrong is visible as a panel that stops short of
# the card it sits in or spills out of it. It was 820 px flat, which is what
# the content was worth when the page was one column and had no rail.
def erp_inner_px(lay)
  inner = erp_content_px(lay) - 2 * space_px(lay["wide"] ? 6 : 4, lay["density"]) - 2 * space_px(5, lay["density"])
  inner < 320 ? 320 : inner
end

# The handler answers the same question as the view: a drag is a fraction of
# this number, so a split that disagreed with itself would jump under the
# hand.
def gallery_split_extent(state)
  erp_inner_px(erp_layout(state))
end

def gallery_split(state)
  extent = gallery_split_extent(state)

  column({"gap": 3}, [
    h2("Split panes"),
    muted("Drag either divider. Tab to one and use the arrow keys."),
    split_pane({
      "key": "gsplit",
      "dir": "row",
      "size": extent,
      "cross": 260,
      "fraction": state["split_x"],
      "min_a": 160,
      "min_b": 200,
      "on_drag": "split_x",
      "dragging": state["split_x_drag"],
      "label": "Resize the sidebar",
      "a": fn(px) {
        split_pane({
          "key": "gsplit_y",
          "dir": "column",
          "size": 260,
          "cross": px,
          "fraction": state["split_y"],
          "min_a": 70,
          "min_b": 70,
          "on_drag": "split_y",
          "dragging": state["split_y_drag"],
          "label": "Resize the filter list",
          "a": fn(ph) { gallery_split_pane("Filters", px, ph, "info") },
          "b": fn(ph) { gallery_split_pane("Saved", px, ph, "success") }
        })
      },
      "b": fn(px) { gallery_split_detail(px) }
    })
  ])
end

# The content genuinely changes shape with the panel: below 220 px it drops to
# a single stacked column and the badge goes away.
def gallery_split_pane(title, px, ph, tone)
  roomy = pane_min(px, "md")
  head = roomy ? row({"gap": 2, "align": "center"}, [
    text(title, {"weight": "semibold"}),
    spacer(),
    badge(pane_bp(px), tone)
  ]) : text(title, {"weight": "semibold"})

  column({"pad": [2, 3, 2, 3], "gap": 2, "bg": "surface.raised", "height": ph}, [
    head,
    muted(px.to_s + " x " + ph.to_s)
  ])
end

# The detail pane goes from one column to two as soon as it has the room for
# them, on its own breakpoint and nobody else's.
def gallery_split_detail(px)
  cells = [
    stat("Rows", "10,024", "invoices"),
    stat("Open", "312", "unpaid")
  ]
  body = pane_min(px, "lg") ? row({"gap": 3}, cells) : column({"gap": 3}, cells)
  column({"pad": [3, 3, 3, 3], "gap": 3, "bg": "surface.base", "height": 260}, [
    row({"gap": 2, "align": "center"}, [
      text("Detail", {"weight": "semibold"}),
      spacer(),
      muted(pane_bp(px) + " · " + px.to_s + " px")
    ]),
    divider(),
    body
  ])
end

# What sits beside the progress bar: a percentage, a spinner and three
# labels. It refuses to shrink, so the row spends its narrowness on the
# bar; if the labels still do not fit on one line they wrap among
# themselves rather than breaking a word.
def progress_legend
  row(
    {
      "gap": 2,
      "align": "center",
      "wrap": "wrap",
      "shrink": 0
    },
    [
      muted("62 %"),
      spinner(),
      badge("on track", "success"),
      chip("Lyon", "", {}),
      chip("excl. rebates", "chip_drop", {"key": "rebates"})
    ]
  )
end

# ---- Meridian Industrial ---------------------------------------------------
#
# The gallery is an application now. Every widget the catalogue has is still
# on this page, but it is on it the way a working system would have it: six
# sections behind a rail, a parts distributor's figures inside them, and forms
# that judge what is typed into them. The data is `erp_data.sl`, and none of
# it is real.
#
# Which section is up is `state["section"]` and nothing else. Navigation that
# lived in the client would be navigation the server could not answer for —
# no deep link, no permission check, and a back button that lies. One `scroll`
# holds the active section; the rail and the top bar are outside it, so the
# page moves under a header that stays.

ERP_SECTIONS = ["Dashboard", "Live", "Orders", "Customers", "Inventory", "Scene", "Files", "Reports", "Campaigns", "Settings", "Catalogue"]
# The page transitions to try, as `motion` names (03 §5.2). `none` is first
# and is the default: every one of the others is the client's rendering of a
# change it was going to make anyway, so turning them all off has to leave an
# application that still works exactly as it did.
#
# Only the arriving page's direction is named. The one leaving goes the other
# way without being told, which is why "Slide" is one entry and not two.
ERP_MOTIONS = ["none", "fade", "scale", "trailing", "bottom"]
ERP_STATUSES = ["Any status", "Draft", "Confirmed", "Picked", "Invoiced", "Late"]
ERP_DEMO_WH = ["Lyon dock", "Lyon-Sud", "Nantes", "Antwerp"]
# What each section looks like, from the client's own set: no font, no
# fetch, a name and a table (`crates/eui-render/src/icons.rs`).
ERP_SECTION_ICONS = {"Dashboard": "grid", "Live": "circle", "Orders": "doc", "Customers": "users", "Inventory": "box", "Scene": "scene", "Files": "folder", "Reports": "chart", "Campaigns": "filter", "Settings": "sliders", "Catalogue": "star"}

ERP_PER_PAGE = 7

# The three shapes this page takes, decided once so that the view, the charts
# and the split handler cannot disagree about them.
def erp_layout(state)
  view = state["viewport"] ?? {}
  w = view["width"] ?? 1280
  {
    "w": w,
    "density": view["density"] ?? "cozy",
    "rail": bp_min(w, "lg"),
    "wide": bp_min(w, "md"),
    "roomy": bp_min(w, "sm")
  }
end

# The width the content actually gets. A canvas is painted at the size the
# *server* chose (04 §6), so every chart on this page is drawn against this
# number — and the rail comes out of it, or every chart is 200 px too wide
# the moment the window is big enough to show one.
def erp_content_px(lay)
  lay["rail"] ? lay["w"] - 201 : lay["w"]
end

# ---- The shell -------------------------------------------------------------

def erp_topbar(state, lay)
  section = state["section"] ?? "Dashboard"
  account = popover(
    icon_button("⋯", "acct_toggle", {}, {
      "icon": "more_v",
      "name": "Account",
      "key": "erp_acct",
      "expanded": state["acct_open"] == true
    }),
    [menu(["Profile", "Preferences", "Sign out"], "acct_pick")],
    state["acct_open"] == true
  )
  crumbs = breadcrumb([{"label": "Meridian", "path": "Dashboard"}, {
    "label": section,
    "path": section
  }], "nav")
  # The menu button only appears where it is the *only* way to the sections.
  # Above `sm` the navbar above already lists all six, and a hamburger next
  # to a visible menu is furniture.
  head = lay["roomy"] ? crumbs : row(
    {"gap": 2, "align": "center", "shrink": 0},
    [icon_button("≡", "nav_toggle", {}, {"icon": "menu", "name": "Sections", "key": "erp_nav"}), crumbs]
  )
  tail = [
    icon_button("⌘K", "palette_toggle", {}, {
      "icon": "search",
      "name": "Commands",
      "key": "erp_palette",
      "expanded": state["palette"] == true
    }),
    segmented(["Day", "Week", "Month"], state["seg"], "seg"),
    select(
      ERP_MOTIONS,
      state["page_motion"] ?? "none",
      state["page_motion_open"] == true,
      "page_motion_toggle",
      "page_motion_pick",
      {"key": "erp_motion", "name": "Page transition"}
    ),
    theme_toggle(),
    account
  ]
  tail = [sized_input(state["search"] ?? "", "search", 200)].concat(tail) if lay["wide"]
  toolbar([head, spacer()].concat(tail))
end

# What the palette offers. Navigation first, then the two verbs the page
# actually has. A command is an id the handler already knows.
def erp_commands
  ERP_SECTIONS.map(fn(s) {
    {"id": "nav:" + s, "label": s, "group": "Go to", "hint": "", "icon": ERP_SECTION_ICONS[s] ?? "dot"}
  }).concat([
    {"id": "export", "label": "Export orders", "group": "Orders", "hint": "", "icon": "arrow_down"},
    {"id": "order_new", "label": "New order", "group": "Orders", "hint": "", "icon": "plus"}
  ])
end

def erp_palette_pick(state, id)
  state = set_key(set_key(set_key(state, "palette", false), "palette_query", ""), "palette_at", -1)
  return set_key(state, "section", id.substring(4, id.length())) if id.index_of("nav:") == 0
  return erp_say(state, "Sixty-three orders exported") if id == "export"
  return set_key(set_key(state, "nf_open", true), "nf_tried", false) if id == "order_new"

  state
end

def erp_palette_key(state, params)
  key = (params["payload"] ?? [""])[0]
  words = command_match(erp_commands(), state["palette_query"] ?? "")
  return set_key(state, "palette_at", tag_highlight(words.length(), state["palette_at"] ?? -1, 1)) if key == "ArrowDown"
  return set_key(state, "palette_at", tag_highlight(words.length(), state["palette_at"] ?? -1, -1)) if key == "ArrowUp"
  return set_key(set_key(state, "palette", false), "palette_query", "") if key == "Escape"

  state
end

def erp_combo_key(state, params)
  key = (params["payload"] ?? [""])[0]
  words = combo_filter(ERP_STATUSES, state["combo_query"] ?? "")
  return set_key(state, "combo_at", tag_highlight(words.length(), state["combo_at"] ?? -1, 1)) if key == "ArrowDown"
  return set_key(state, "combo_at", tag_highlight(words.length(), state["combo_at"] ?? -1, -1)) if key == "ArrowUp"
  return set_key(set_key(state, "select_open", false), "combo_query", "") if key == "Escape"

  state
end

def erp_combo_submit(state)
  words = combo_filter(ERP_STATUSES, state["combo_query"] ?? "")
  at = state["combo_at"] ?? -1
  picked = ""
  picked = words[at] if at >= 0 && at < words.length()
  picked = words[0] if picked == "" && words.length() == 1
  return set_key(set_key(state, "select_open", false), "combo_query", "") if picked == ""

  set_key(set_key(set_key(set_key(state, "select_value", picked), "select_open", false), "combo_query", ""), "page", 1)
end

# Sample data for the second catalogue card. Flat literals rather than
# generated rows: what these show is a widget, and a widget is easier to
# judge against figures you can read than against a loop.
ERP_DEMO_PEOPLE = [
  {"initial": "C", "tone": "accent.base"},
  {"initial": "G", "tone": "success.base"},
  {"initial": "T", "tone": "warning.base"},
  {"initial": "N", "tone": "info.base"},
  {"initial": "R", "tone": "danger.base"},
  {"initial": "P", "tone": "accent.base"}
]

ERP_DEMO_LINES = [
  {"id": "o1", "ref": "SO-24003", "who": "Linus GmbH", "amount": "12 480 €",
   "lines": ["3 × DN80 flange · 4 160 €", "12 × gasket set · 0 €", "Delivery 18 Sep, Lyon dock"]},
  {"id": "o2", "ref": "SO-24004", "who": "Ateliers Roche", "amount": "3 900 €",
   "lines": ["1 × bracket 2240 · 3 900 €", "Delivery 21 Sep, Nantes"]},
  {"id": "o3", "ref": "SO-24005", "who": "Nordwerk", "amount": "27 010 €",
   "lines": ["6 × DN80 flange · 8 320 €", "2 × pump housing · 18 690 €", "Part shipped 12 Sep"]}
]

ERP_DEMO_BOM = [
  {"id": "asm", "cells": ["Pump assembly 2231", "1", "ea"], "children": [
    {"id": "hous", "cells": ["Housing, cast", "1", "ea"], "children": [
      {"id": "raw", "cells": ["Iron, GG25", "6.4", "kg"], "children": []},
      {"id": "mach", "cells": ["Machining", "0.8", "h"], "children": []}
    ]},
    {"id": "flg", "cells": ["Flange DN80", "2", "ea"], "children": []},
    {"id": "seal", "cells": ["Seal kit", "1", "set"], "children": [
      {"id": "ring", "cells": ["O-ring 80×3", "2", "ea"], "children": []}
    ]}
  ]},
  {"id": "pack", "cells": ["Crate, 600×400", "1", "ea"], "children": []}
]

ERP_DEMO_DIFF = [
  {"kind": "hunk", "text": "@@ erp_files_defaults", "old": "", "new": ""},
  {"kind": "same", "text": "    \"file_sel\": \"\",", "old": "63", "new": "63"},
  {"kind": "add", "text": "    \"file_over\": false,", "old": "", "new": "64"},
  {"kind": "same", "text": "    \"attaching\": \"\",", "old": "64", "new": "65"},
  {"kind": "hunk", "text": "@@ tile", "old": "", "new": ""},
  {"kind": "del", "text": "  node[\"s\"][\"width\"] = \"auto\"", "old": "1871", "new": ""},
  {"kind": "del", "text": "  node[\"s\"][\"basis\"] = basis", "old": "1872", "new": ""},
  {"kind": "add", "text": "  restyle(node, {\"width\": \"auto\", \"basis\": basis})", "old": "", "new": "1871"}
]

ERP_DEMO_EVENTS = [
  {"at": "09:12", "title": "Warehouse Lyon picked 34 lines", "body": "against SO-24003", "tone": "success.base", "icon": "check"},
  {"at": "08:40", "title": "Invoice FA-1003 sent", "body": "Linus GmbH · 12 480 €", "tone": "accent.base"},
  {"at": "Yesterday", "title": "Reorder point reached", "body": "Flange DN80 · 6 left", "tone": "warning.base", "icon": "warning"},
  {"at": "Yesterday", "title": "Quote QT-8871 accepted", "tone": "accent.base"},
  {"at": "11 Sep", "title": "Supplier price list updated", "body": "Nordwerk · 41 lines", "tone": "info.base"}
]

ERP_DEMO_FUNNEL = [
  {"label": "Quoted", "value": 1284},
  {"label": "Confirmed", "value": 863},
  {"label": "Picked", "value": 704},
  {"label": "Invoiced", "value": 651}
]

ERP_DEMO_BRIDGE = [
  {"label": "Opening", "delta": 128940, "total": true},
  {"label": "Invoiced", "delta": 412380},
  {"label": "Paid", "delta": 0 - 361200},
  {"label": "Credited", "delta": 0 - 18420},
  {"label": "Written off", "delta": 0 - 4100},
  {"label": "Closing", "delta": 157600, "total": true}
]

ERP_DEMO_SPREAD = [
  {"label": "Lyon dock", "min": 4, "q1": 7, "median": 9, "q3": 12, "max": 21},
  {"label": "Lyon-Sud", "min": 5, "q1": 8, "median": 11, "q3": 14, "max": 19},
  {"label": "Nantes", "min": 3, "q1": 6, "median": 8, "q3": 10, "max": 26},
  {"label": "Antwerp", "min": 6, "q1": 11, "median": 14, "q3": 18, "max": 24}
]

ERP_SHORTCUTS = [
  {"name": "Everywhere", "keys": [
    {"keys": ["Ctrl", "K"], "does": "Open the command palette"},
    {"keys": ["?"], "does": "This sheet"},
    {"keys": ["Escape"], "does": "Close what is open"}
  ]},
  {"name": "Lists", "keys": [
    {"keys": ["↑", "↓"], "does": "Walk the rows"},
    {"keys": ["Enter"], "does": "Open the row"},
    {"keys": ["Space"], "does": "Pick up a card"}
  ]}
]

# Rows keyed by the very names the builder offers, so `filter_match?` reads
# them without a schema in between.
ERP_DEMO_ROWS = [
  {"id": "r1", "Status": "Late", "Customer": "Linus GmbH", "Amount": "12480", "Warehouse": "Lyon dock"},
  {"id": "r2", "Status": "Unpaid", "Customer": "Ateliers Roche", "Amount": "3900", "Warehouse": "Nantes"},
  {"id": "r3", "Status": "Late", "Customer": "Nordwerk", "Amount": "27010", "Warehouse": "Antwerp"},
  {"id": "r4", "Status": "Picked", "Customer": "Linus GmbH", "Amount": "8120", "Warehouse": "Lyon-Sud"},
  {"id": "r5", "Status": "Invoiced", "Customer": "Vialta", "Amount": "1450", "Warehouse": "Lyon dock"},
  {"id": "r6", "Status": "Late", "Customer": "Vialta", "Amount": "34900", "Warehouse": "Nantes"},
  {"id": "r7", "Status": "Unpaid", "Customer": "Nordwerk", "Amount": "760", "Warehouse": "Antwerp"},
  {"id": "r8", "Status": "Picked", "Customer": "Ateliers Roche", "Amount": "19300", "Warehouse": "Lyon dock"}
]

ERP_FILTER_FIELDS = ["Status", "Customer", "Amount", "Warehouse"]
ERP_FILTER_CMPS = ["is", "is not", "contains", ">", "<"]

# Every icon `crates/eui-render/src/icons.rs` draws, in the order it defines
# them. An unknown name draws nothing and keeps its box (03 §1), so a name
# this list has and the client does not leaves a labelled gap -- which is the
# right way for a catalogue to be wrong.
ERP_ICON_NAMES = [
  "chevron_down", "chevron_up", "chevron_left", "chevron_right",
  "check", "minus", "plus", "close", "menu", "grip",
  "arrow_up", "arrow_down", "arrow_left", "arrow_right",
  "more_h", "more_v", "dot", "search", "circle", "calendar",
  "logout", "warning", "grid", "doc", "users", "box",
  "folder", "star", "filter", "chart", "sliders"
]

ERP_DEMO_BULK = [
  {"label": "Chase", "event": "demo_bulk", "icon": "arrow_right"},
  {"label": "Export", "event": "demo_bulk", "icon": "doc"},
  {"label": "Archive", "event": "demo_bulk", "tone": "danger"}
]

def erp_demo_otp(state, params, props)
  was = (state["demo_otp"] ?? "").to_s
  next_otp = otp_apply(was, (params["kind"] ?? "").to_s, params["payload"], props, {})
  state = set_key(set_key(set_key(state, "demo_otp", next_otp), "demo_otp_focus", true), "demo_otp_gen", (state["demo_otp_gen"] ?? 0) + 1)
  return erp_say(state, "Code accepted") if next_otp.length() == 6 && was.length() < 6

  state
end

def erp_demo_mark(state, props)
  mark = (props["option"] ?? "").to_s
  marks = state["demo_marks"] ?? []
  set_key(state, "demo_marks", marks.includes?(mark) ? marks.filter(fn(m) { m != mark }) : marks.concat([mark]))
end

def erp_demo_row(state, props)
  id = (props["id"] ?? "").to_s
  open = state["demo_rows"] ?? []
  set_key(state, "demo_rows", open.includes?(id) ? open.filter(fn(x) { x != id }) : open.concat([id]))
end

def erp_demo_tree(state, props)
  id = (props["id"] ?? "").to_s
  open = state["demo_tree"] ?? []
  set_key(state, "demo_tree", open.includes?(id) ? open.filter(fn(x) { x != id }) : open.concat([id]))
end

# Both ends arrive together, because the client moved one of them and knows
# what the other is. `range_moved`, `range_takes?` and `range_holding?` were
# all the inference this used to need, and the drag flag was the state that
# inference ran on; the client resolves the gesture now and there is nothing
# left here but the pair.
#
# The keyboard went with them: each handle is its own focus stop, so the
# arrows move the one the ring is on and no longer have to pick a side.
def erp_demo_range(state, params, props)
  pair = params["payload"] ?? []
  low = int(pair[0] ?? state["demo_low"] ?? 0)
  high = int(pair[1] ?? state["demo_high"] ?? 10000)
  low = 0 if low < 0
  high = 10000 if high > 10000
  low = high if low > high
  set_key(set_key(state, "demo_low", low), "demo_high", high)
end

# The selection, scoped to this demo. `selection_scoped` empties it when the
# scope it was made under is not the one being asked about, which is what
# stops "all except these" meaning a different set of rows than it did.
# The width the catalogue's split pane is laid out across, which is what
# `split_event` turns a pointer offset into a fraction against.
def lay_extent_for_cat(state)
  erp_layout(state)["wide"] ? 700 : 320
end

def erp_cat_pick(state)
  selection_scoped(state["cat_pick_sel"], "cat")
end

def erp_demo_sel(state)
  selection_scoped(state["demo_sel"], "demo")
end

def erp_demo_shown(state)
  filter_apply(ERP_DEMO_ROWS, state["demo_filter"])
end

def erp_demo_bulk(state, props)
  bulk_n = props["count"] ?? 0
  bulk_what = (props["action"] ?? "Done").to_s
  erp_say(set_key(state, "demo_sel", selection([], "demo")), bulk_what + " " + bulk_n.to_s + (bulk_n == 1 ? " row" : " rows"))
end

def erp_demo_view_pick(state, props)
  view = views_find(state["demo_views"], (props["id"] ?? "").to_s)
  return state if view.nil?

  set_key(set_key(set_key(state, "demo_filter", view["filter"]), "demo_view", view["id"]), "demo_view_dirty", false)
end

# The name is the question, which saves anybody typing one: `filter_says`
# already has to read the tree back for the chip, and a view called
# "Status is Late and Amount > 10000" is a view you can pick out of a row of
# them. A field to name it by hand is what a real application adds next.
def erp_demo_view_save(state)
  id = "v" + ((state["demo_views"] ?? []).length() + 1).to_s
  name = filter_says(state["demo_filter"])
  name = name.substring(0, 40) + "…" if name.length() > 40
  set_key(set_key(set_key(state, "demo_views", views_add(state["demo_views"], id, name, state["demo_filter"])), "demo_view", id), "demo_view_dirty", false)
end

def erp_demo_view_drop(state, props)
  id = (props["id"] ?? "").to_s
  out = set_key(state, "demo_views", views_drop(state["demo_views"], id))
  (state["demo_view"] ?? "").to_s == id ? set_key(out, "demo_view", "") : out
end

def erp_demo_filter_slot(state, props)
  want = (props["path"] ?? "").to_s + ":" + (props["slot"] ?? "").to_s
  (state["demo_filter_open"] ?? "").to_s == want ? "" : want
end

def erp_demo_filter_set(state, props, slot, value)
  path = (props["path"] ?? "").to_s
  # `{slot: value}` would be a literal key named "slot"; a hash takes a
  # dynamic one by assignment.
  out = set_key(set_key(state, "demo_filter", filter_edit(state["demo_filter"], path, fn(leaf) {
    edited = leaf
    edited[slot] = value
    edited
  })), "demo_filter_open", "")
  set_key(out, "demo_view_dirty", (state["demo_view"] ?? "") != "")
end

def erp_demo_wh_key(state, params)
  key = (params["payload"] ?? [""])[0]
  words = combo_filter(ERP_DEMO_WH, state["demo_wh_query"] ?? "")
  return set_key(state, "demo_wh_at", tag_highlight(words.length(), state["demo_wh_at"] ?? -1, 1)) if key == "ArrowDown"
  return set_key(state, "demo_wh_at", tag_highlight(words.length(), state["demo_wh_at"] ?? -1, -1)) if key == "ArrowUp"
  return set_key(set_key(state, "demo_wh_open", false), "demo_wh_query", "") if key == "Escape"

  state
end

def erp_demo_wh_submit(state)
  words = combo_filter(ERP_DEMO_WH, state["demo_wh_query"] ?? "")
  at = state["demo_wh_at"] ?? -1
  picked = ""
  picked = words[at] if at >= 0 && at < words.length()
  picked = words[0] if picked == "" && words.length() == 1
  return set_key(set_key(state, "demo_wh_open", false), "demo_wh_query", "") if picked == ""

  set_key(set_key(set_key(state, "demo_wh", picked), "demo_wh_open", false), "demo_wh_query", "")
end

def erp_palette_submit(state)
  words = command_match(erp_commands(), state["palette_query"] ?? "")
  at = state["palette_at"] ?? -1
  return erp_palette_pick(state, words[at]["id"]) if at >= 0 && at < words.length()
  return erp_palette_pick(state, words[0]["id"]) if words.length() == 1

  state
end

# The rail: where you are, what you can reach from here, and whose session
# this is. The profile belongs at the bottom of it — an application people
# sign into says who they are signed in as somewhere, and the top bar is
# already carrying the section, the search and the period.
#
# `sidebar` still draws the links; it is stripped of its own surface and
# border here because the rail around it now owns those, and a panel with
# two borders down one edge is a panel with a seam in it.
def erp_rail(state)
  links = restyle(
    sidebar(ERP_SECTIONS, state["section"], "nav", ERP_SECTION_ICONS),
    {"width": "100%", "bg": "none", "border": 0, "pad": 2}
  )
  column(
    {"tw": "flex-col w-[200px] h-full bg-white border-r border-gray-200"},
    [
      row(
        {"tw": "items-center gap-2 w-full px-3 pt-3 pb-2"},
        [initial_avatar("M", "accent.base", 24), text("Meridian", tw_style("text-base font-semibold"))]
      ),
      links,
      spacer(),
      divider(),
      erp_profile(state)
    ]
  )
end

# Who is signed in, and the one control that belongs beside them. The way
# out is an icon and not a word: it sits on the baseline of the name it
# belongs to, and a rail this narrow has no room for a second row of links.
def erp_profile(state)
  row(
    {"gap": 2, "align": "center", "width": "100%", "pad": [3, 3, 3, 3]},
    [
      initial_avatar("C", "info.base", 28),
      column(
        {"gap": 0, "grow": 1},
        [text("Camille Roy", {"weight": "semibold", "size": 1}), muted("Sales · Lyon")]
      ),
      icon_button("⇥", "sign_out", {}, {
        "icon": "logout",
        "name": "Sign out",
        "key": "erp_signout",
        "size": "sm"
      })
    ]
  )
end

# The rail, or — narrow — a navbar with the sections in a drawer behind it.
# The drawer is a layer, so it is composed by the view, not by the shell.
def erp_shell(state, lay, page)
  # `grow` alone, and the `height: "100%"` that used to sit beside it is the
  # bug it looks like a belt for. This column holds the top bar and the page;
  # 100% is 100% of the row it sits in, so it came out as tall as the whole
  # window while starting below a 31 px bar — overflowing by exactly that,
  # and putting the bottom of every section where no scroll offset reaches.
  # The last card of a page was simply not gettable to. `grow` takes the room
  # that is left, which is what both of them were trying to say.
  content = column({"gap": 0, "grow": 1, "min_height": 0}, [erp_topbar(state, lay), page])
  return row(
    {"gap": 0, "width": "100%", "height": "100%"},
    [erp_rail(state), content]
  ) if lay["rail"]

  # Below `sm` the six section names cannot share a line and start breaking
  # inside their own words, so the navbar goes and the menu button in the
  # top bar — which is only drawn at this size — is the way to them.
  return column({"gap": 0, "width": "100%", "height": "100%"}, [content]) unless lay["roomy"]

  column(
    {"gap": 0, "width": "100%", "height": "100%"},
    [navbar("Meridian", ERP_SECTIONS, state["section"], "nav"), content]
  )
end

# A card with a title, an optional aside, and a body — the shape nearly every
# card on this page has, written once.
#
# The title is Tailwind UI's card heading, `text-base font-semibold`, written
# in its classes: `tw()` is how a screen that is not the catalogue keeps to
# the catalogue's look without copying its style hashes.
def erp_card(title, aside, children)
  head = row(
    {"tw": "items-center gap-3 w-full"},
    [text(title, tw_style("text-base font-semibold text-gray-900 grow"))].concat(aside)
  )
  card({"gap": 4, "width": "100%"}, [head].concat(children))
end

# ---- Dashboard -------------------------------------------------------------

# `grow` and `basis` are main-axis, and which axis that is changes with the
# layout. Side by side the two panels share the row's width and a basis of
# 340 is a width; stacked, the very same style asks for a *height* of 340 —
# less than the activity list needs, so its last rows were drawn below the
# card's own bottom edge, over the card after it. Narrow, the panels take
# the height their content asks for and nothing else.
def erp_panel_style(lay)
  return {"gap": 3, "width": "100%", "grow": 1, "basis": 340} if lay["wide"]
  {"gap": 3, "width": "100%"}
end

# ---- The floor, live -------------------------------------------------------
#
# The one card on this dashboard that moves while nobody touches it, and the
# only one whose cost is worth watching rather than reading about.
#
# The mechanism is the last four lines of `erp_live_card`: the card carries a
# `wake` prop and a `wake` handler, so the client sends one event every
# `live_ms` milliseconds for as long as it carries both (06 §1.1). Taking the
# prop away stops the clock, and so does leaving the section — the node goes
# with the page and the clock goes with the node. Nothing polls, nothing is
# held open, and the server has no timer of its own; it never has.
#
# What a tick costs is on screen. The dev bar along the bottom prints the view
# time, the encode time, the ops, the bytes, and — the figure this card exists
# to make visible — `interned`: the session's atom, style, colour and chunk
# tables. **Those four numbers must stay flat while this runs.** They are
# define-once tables (02 §5) of 65 535, 65 535, 4 095 and 4 095 entries, and
# none of them ever reuses an id, so a view that derives a style or a colour
# from a live reading grows one of them on every tick and ends the session in
# an afternoon. Watching them not move is the demonstration; the chart is what
# makes it worth watching.
#
# 500 ms is the default because it is what a monitor wants: fast enough that
# the window is alive, slow enough that a person can finish reading a number
# before it changes. 200 ms sits beside it as the fastest cadence worth
# offering — 06 §1.1 raises anything under 100 ms to 100 ms, so an option of
# 50 would be demonstrating a number the client quietly replaces.

ERP_LIVE_RATES = ["200 ms", "500 ms", "1 s"]

def erp_live_defaults
  {"live_t": 0, "live_on": true, "live_ms": 500}
end

def erp_live_rate(state, option)
  lr_ms = 500
  lr_ms = 200 if option == "200 ms"
  lr_ms = 1000 if option == "1 s"
  set_key(state, "live_ms", lr_ms)
end

def erp_live_label(ll_ms)
  return "200 ms" if ll_ms == 200
  return "1 s" if ll_ms == 1000

  "500 ms"
end

# A tile a line, reading the same window the chart draws. The sparkline gets
# the last twenty-four samples and not all sixty: a tile is a glance, and at
# 150 px sixty readings is a smear with no shape in it.
def erp_live_tiles(lt_sets, lt_count)
  lt_from = lt_count > 24 ? lt_count - 24 : 0
  range(0, 3).map(fn(lt_i) {
    lt_vals = lt_sets[lt_i];
    lt_now = lt_vals[lt_vals.length() - 1];
    lt_delta = lt_now - lt_vals[0];
    tile(200, stat_spark(
      ERP_WAREHOUSES[lt_i],
      str(lt_now) + " / min",
      chart_signed(lt_delta) + " across the window",
      lt_vals.slice(lt_from, lt_count),
      150
    ))
  })
end

# How often this page is redrawing, in the words the sentence around it wants.
def erp_live_per_second(lp_ms)
  return "five times a second" if lp_ms == 200
  return "once a second" if lp_ms == 1000

  "twice a second"
end

# `lv_sets` is handed in rather than generated here, because both cards on this
# page draw the same window and each was building its own. Measured with
# `EUI_TRACE=1`: the tick is about 15 ms of view, of which the window and the
# paths it feeds are 5 to 6 — a page cut to a fifteen-sample window renders in
# 10 — and the remaining 10 is the shell, which every event on every section
# of this application pays. So the saving is a third of a third; it is here
# because generating the same sixty readings twice is not a thing to leave in
# a card whose whole subject is what a tick costs.
def erp_live_card(state, lay, lv_sets)
  lv_t = state["live_t"] ?? 0
  lv_on = (state["live_on"] ?? true) == true
  lv_ms = state["live_ms"] ?? 500
  lv_count = lv_sets[0].length()
  lv_w = erp_inner_px(lay)
  lv_head = [
    badge(lv_on ? "live" : "paused", lv_on ? "success" : "warning"),
    segmented(ERP_LIVE_RATES, erp_live_label(lv_ms), "live_rate"),
    secondary_button(lv_on ? "Pause" : "Resume", "live_play")
  ]
  lv_body = [
    muted("Three conveyor lines, one reading every " + erp_live_label(lv_ms) + ". The card carries a wake and a wake handler; nothing else here does. Watch `interned` in the bar along the bottom — those four tables never reuse an id, so on a page that redraws " + erp_live_per_second(lv_ms) + " they are the numbers that have to stay still."),
    row({"gap": 3, "width": "100%", "wrap": "wrap"}, erp_live_tiles(lv_sets, lv_count)),
    chart_stream(lv_sets, ERP_WAREHOUSES, lv_w, 210, erp_floor_labels(lv_ms, lv_count), ERP_FLOOR_TARGET, "Target"),
    column({"gap": 1, "width": "100%"}, [
      row({"gap": 2, "align": "center", "width": "100%"}, [
        muted("All three together, against " + str(ERP_FLOOR_CEILING) + " a minute"),
        spacer(),
        text(str(erp_floor_total(lv_sets, lv_count - 1)), {"weight": "semibold"})
      ]),
      chart_strip(erp_floor_totals(lv_sets, lv_count), ERP_FLOOR_CEILING, lv_w, 26)
    ]),
    muted("Tick " + str(lv_t) + " · " + str(lv_count) + " samples · every point in a window that moves has moved, so the whole `paths` prop goes again on each tick. That is what the `B` figure in the bar is counting, and why the coordinates are whole pixels.")
  ]
  lv_card = erp_card("The floor, right now", lv_head, lv_body)
  return lv_card unless lv_on

  lv_card["p"] = {"wake": lv_ms}
  lv_card["on"] = {"wake": "live_tick"}
  lv_card
end

# What one line is allowed to be doing, for its own strip. The three run 37 to
# 142, 25 to 131 and 14 to 119 (`erp_floor_at`), so 150 puts an ordinary
# minute in the green and a peak over the line — the same reasoning as
# `ERP_FLOOR_CEILING`, applied to a third of the floor.
ERP_FLOOR_LINE_CEILING = 150

# Each line's own history, under the total. The same window and the same
# cells, one strip a line: the total strip says whether the floor is coping,
# and these say which line is the reason it is not.
def erp_live_lines(state, lay, ll_sets)
  ll_w = erp_inner_px(lay)
  ll_rows = range(0, 3).map(fn(ll_i) {
    ll_vals = ll_sets[ll_i];
    column({"gap": 1, "width": "100%"}, [
      row({"gap": 2, "align": "center", "width": "100%"}, [
        muted(ERP_WAREHOUSES[ll_i]),
        spacer(),
        text(str(ll_vals[ll_vals.length() - 1]) + " / min", {"size": 0, "weight": "semibold"})
      ]),
      chart_strip(ll_vals, ERP_FLOOR_LINE_CEILING, ll_w, 20)
    ])
  })
  erp_card(
    "Each line",
    [muted("against " + str(ERP_FLOOR_LINE_CEILING) + " a minute")],
    [column({"gap": 3, "width": "100%"}, ll_rows)]
  )
end

# The live section: the card above, given the page.
#
# On its own section rather than on the dashboard, for a reason worth writing
# down. A `wake` is the one thing in this application that costs something
# while nobody is doing anything, and on the dashboard it would tick for every
# visitor who opened Meridian and went to make coffee. It also broke the
# tests, which is how it got here: every gallery case in `soli_e2e.rs` mounts
# on the dashboard, sends an event and waits for the sequence number to move.
# A clock that moves it twice a second on its own turns each of those waits
# into a race, and the assertion after it reads whichever tree arrived first.
#
# Here the clock starts when somebody asks for this page and stops when they
# leave it, because the node carrying the `wake` leaves with the page —
# nothing has to remember to stop it (06 §1.1).
# Sixty samples, which at 500 ms is the last half minute. It is a constant and
# not a setting: the window is what the chart is wide enough to draw one mark
# a pixel of, and a person reading a floor wants the last minute rather than
# the last hour — for the hour there is a chart of the day, and it is not
# live.
ERP_LIVE_WINDOW = 60

def erp_live_section(state, lay)
  ls_sets = erp_floor_window(state["live_t"] ?? 0, ERP_LIVE_WINDOW)
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [erp_live_card(state, lay, ls_sets), erp_live_lines(state, lay, ls_sets)]
  )
end

def erp_dashboard(state, lay)
  panels = [erp_activity_card(state, lay), erp_pipeline_card(state, lay)]
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [
      erp_kpis(state, lay),
      banner(
        "Three invoices are past due and six parts are under their reorder point.",
        "warning",
        "Open the queue",
        "sheet"
      ),
      erp_target(state, lay),
      erp_board(state, lay),
      erp_charts(state, lay),
      erp_series_charts(state, lay),
      erp_plan_charts(state, lay),
      erp_ranked_charts(state, lay),
      lay["wide"] ? row({"gap": 4, "align": "start", "width": "100%"}, panels) : column({"gap": 4, "width": "100%"}, panels),
      erp_forecast(state, lay),
      erp_release(state, lay)
    ]
  )
end

# The four widgets that were missing, on the first screen, so a visitor
# does not have to know to right-click an order or open Settings. They
# still live in those places too — this card is how you find them.
# The second half of the catalogue: what was added after the first card was
# written, and what the first card had no room for.
#
# It is a card and not a section because these are widgets rather than work:
# a person looking at Meridian to see what EUI can draw should not have to
# know that "Inventory" is where the tree table lives.
# The catalogue, on its own page.
#
# These cards were on the dashboard, which was the wrong place twice over: a
# dashboard is what an application shows someone who opened it to do their
# job, and every widget parked there was a row between them and their
# figures. Here they are the page, and the rail says so.
# The three of them together, because apart they are each half a thing: a
# builder that filters nothing, a bar over rows nobody chose, and a name for
# a question that was never asked.
def erp_demo_query(state, lay)
  q_shown = erp_demo_shown(state)
  q_sel = erp_demo_sel(state)
  q_index = selection_index(q_sel)
  q_widths = lay["wide"] ? [110, 190, 110, 130] : [90, 120, 90, 100]
  q_rows = q_shown.map(fn(q_r) {
    q_ticked = selection_in?(q_index, q_sel, q_r["id"])
    control({
      "key": "demo_q:" + q_r["id"].to_s,
      "kind": "box",
      "tone": "quiet",
      "selected": q_ticked,
      "shape": {
        "display": "row", "gap": 4, "align": "center", "width": "100%",
        "justify": "start", "pad": [1, 3, 1, 3], "radius": 0,
        "border": [0, 0, 1, 0], "border_color": "border.subtle", "min_width": 0
      },
      "on": {"click": "demo_row_pick"},
      "props": {"id": q_r["id"]},
      "a11y": {"role": "row", "label": q_r["Customer"].to_s, "checked": q_ticked},
      "c": [check_mark(q_ticked, false, false, "sm"),
            text(q_r["Status"], {"width": q_widths[0]}),
            text(q_r["Customer"], {"width": q_widths[1]}),
            text(grouped_number(int(q_r["Amount"].to_f)) + " €", {"width": q_widths[2]}),
            text(q_r["Warehouse"], {"width": q_widths[3]})]
    })
  })
  q_head = row({"gap": 4, "align": "center", "width": "100%", "pad": [2, 3, 2, 3], "border": [0, 0, 1, 0], "border_color": "border.default"}, [
    node("box", {"width": checkbox_box_px("sm"), "shrink": 0}, []),
    text("Status", {"width": q_widths[0], "size": 1, "weight": "semibold", "fg": "text.muted"}),
    text("Customer", {"width": q_widths[1], "size": 1, "weight": "semibold", "fg": "text.muted"}),
    text("Amount", {"width": q_widths[2], "size": 1, "weight": "semibold", "fg": "text.muted"}),
    text("Warehouse", {"width": q_widths[3], "size": 1, "weight": "semibold", "fg": "text.muted"})
  ])
  q_empty = q_shown.length() == 0 ? [muted("No row answers that.")] : q_rows
  column({"gap": 2, "width": "100%"}, [
    muted("Filter builder, saved views and a bulk bar"),
    saved_views(state["demo_views"], state["demo_view"], "demo_view_pick", {
      "key": "demo_view",
      "on_save": "demo_view_save",
      "on_drop": "demo_view_drop",
      "dirty": state["demo_view_dirty"] == true
    }),
    filter_builder(state["demo_filter"], {
      "fields": ERP_FILTER_FIELDS,
      "cmps": ERP_FILTER_CMPS,
      "open": (state["demo_filter_open"] ?? "").to_s,
      "on_op": "fb_op",
      "on_add": "fb_add",
      "on_add_group": "fb_group",
      "on_remove": "fb_remove",
      "on_open": "fb_open",
      "on_field": "fb_field",
      "on_cmp": "fb_cmp",
      "on_value": "fb_value"
    }),
    muted(q_shown.length() == 1 ? "1 of 8 rows answers it" : q_shown.length().to_s + " of 8 rows answer it"),
    bulk_bar(q_sel, q_shown.length(), ERP_DEMO_BULK, "demo_row_clear", {"key": "demo_bulk", "on_all": "demo_row_all"}),
    column({"gap": 0, "width": "100%"}, [q_head].concat(q_empty))
  ])
end

# A labelled specimen. Every widget on this page is shown the same way --
# its name, then the thing itself -- so the page reads as a list of what
# exists rather than as a screen that happens to contain some controls.
def spec_of(name, node)
  # `self: start` and no width: a specimen is as wide as the thing it shows.
  # With `width: 100%` every button became a banner and every row of them a
  # column, which is a catalogue that tells you nothing about how big
  # anything is.
  column({"gap": 1, "shrink": 0, "self": "start"}, [muted(name), node])
end

# For the ones whose whole point is that they fill the width they are given.
# What the editor opens on. Short, and with one of everything in it, because
# the point of the entry is that a person can put a caret in it and find out
# what the keys do.
ERP_CAT_MD = [
  "## Release note",
  "",
  "Meridian **1.4** ships the new files section. The picker, the drop zone and the cards below are the same three widgets this note is written with.",
  "",
  "> One line is one block, so this is one quote.",
  "",
  "- Enter starts a new block",
  "- Backspace at the head of one joins it to what is above",
  "- The arrows move the caret between blocks",
  "- **Bold**, *italic*, `code`, ~~struck through~~ and <u>underlined</u>",
  "",
  "- [x] A task, which is a bullet with a box you can press",
  "- [ ] And one still to do",
  "",
  "| Widget | Where it came from |",
  "| --- | --- |",
  "| markdown_editor | this file |",
  "| file_drop | the Files family |",
  "",
  "![A picture is a block, and its caption is a field](public/images/formats/sample.png \"360x240\")"
].join("\n")

def spec_wide(name, node)
  column({"gap": 1, "width": "100%"}, [muted(name), node])
end

def erp_actions_card(state, lay)
  erp_card("Actions", [badge("family", "info")], [
    muted("Everything that answers a press."),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      spec_of("button", button("Primary", "cat_say")),
      spec_of("secondary_button", secondary_button("Secondary", "cat_say")),
      spec_of("danger_button", danger_button("Delete", "cat_say")),
      spec_of("ghost_button", ghost_button("Ghost", "cat_say")),
      spec_of("loading_button", loading_button("Export", "cat_say", "cat_load")),
      spec_of("icon_button", icon_button("+", "cat_say", {}, {"icon": "plus", "name": "Add"})),
      spec_of("theme_toggle", theme_toggle()),
      spec_of("split_button", split_button("Save", "demo_save", {
        "key": "cat_split", "items": ["Save and new", "Save and close"],
        "open": state["demo_split"] == true, "on_toggle": "demo_split_toggle", "on_pick": "demo_split_pick"
      })),
      spec_of("segmented", segmented(["Day", "Week", "Month"], state["seg"] ?? "Week", "seg")),
      spec_of("toggle_group", toggle_group(["Late", "Unpaid", "Hold"], state["demo_marks"] ?? [], "demo_mark", {"key": "cat_toggles"})),
      spec_of("menu (in a popover)", popover(
        secondary_button("Open menu", "cat_menu"),
        [menu(["Duplicate", "Print", "Delete"], "cat_menu_pick")],
        state["cat_menu"] == true
      )),
      spec_of("popconfirm", popconfirm(
        danger_button("Archive", "demo_confirm_open"),
        state["demo_confirm"] == true,
        {"key": "cat_confirm", "question": "Archive it?", "confirm": "Archive",
         "on_confirm": "demo_confirm_yes", "on_cancel": "demo_confirm_no"}
      ))
    ]),
    spec_wide("toolbar", toolbar([
      ghost_button("Cut", "cat_say"), ghost_button("Copy", "cat_say"), ghost_button("Paste", "cat_say"),
      spacer(), badge("read only", "warning")
    ]))
  ])
end

def erp_inputs_card(state, lay)
  narrow = {"width": lay["wide"] ? 260 : "100%"}
  erp_card("Input", [badge("family", "info")], [
    muted("Everything that takes a value. None of them keeps it: the handler does."),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      restyle(text_field("Legal name", (state["cat_text"] ?? "").to_s, "cat_text", {"key": "cat_text", "placeholder": "Meridian Trading Ltd"}), narrow),
      restyle(email_field("Email", "sales@meridian.test", "cat_say", {"key": "cat_mail"}), narrow),
      restyle(number_field("Quantity", (state["cat_num"] ?? "").to_s, "cat_num", {"key": "cat_num", "min": 0, "max": 99}), narrow),
      restyle(currency_field("Amount", (state["demo_amount"] ?? "").to_s, "demo_amount", {"key": "cat_money"}), narrow),
      restyle(password_field("Token", (state["demo_pass"] ?? "").to_s, "demo_pass", {
        "key": "cat_pass", "on_reveal": "demo_pass_reveal", "shown": state["demo_pass_shown"] == true,
        "placeholder": "Paste the API token"
      }), narrow),
      restyle(otp_field("Sign-in code", (state["demo_otp"] ?? "").to_s, {
        "key": "cat_otp",
        "on_input": "demo_otp",
        "take_focus": state["demo_otp_focus"] == true,
        "gen": state["demo_otp_gen"] ?? 0,
        "hint": "Paste a code, or type. Backspace walks back."
      }), {"width": "100%"}),
      restyle(textarea_field("Note", (state["cat_note"] ?? "").to_s, "cat_note", {"key": "cat_note", "rows": 3, "placeholder": "Anything the courier should know"}), narrow)
    ]),
    row({"gap": 5, "wrap": "wrap", "align": "start", "width": "100%"}, [
      spec_of("checkbox", checkbox("Send a copy", state["cat_check"] == true, "cat_check", {})),
      spec_of("switch", switch("Nightly digest", state["cat_switch"] == true, "cat_switch", {})),
      spec_of("radio_group", radio_group(["Standard", "Express"], (state["cat_radio"] ?? "").to_s, "cat_radio", {"key": "cat_radio"})),
      spec_of("rating", rating(state["demo_rating"] ?? 0, "demo_rate", {"key": "cat_rate"})),
      spec_of("slider", slider(state["slider"] ?? 40, 0, 100, "slider", {"step": 5})),
      spec_of("range_slider", column({"gap": 1}, [
        range_slider(state["demo_low"] ?? 0, state["demo_high"] ?? 0, 0, 10000, "demo_range", {
          "key": "cat_range",
          "step": 250,
          "low_label": "From",
          "high_label": "To"
        }),
        muted(grouped_number(state["demo_low"] ?? 0) + " to " + grouped_number(state["demo_high"] ?? 0) + " €")
      ]))
    ]),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      # Both of these were hardcoded `open: false` with their handlers pointed
      # at a toast, so neither could be opened -- a catalogue showing a select
      # that is not a select. They own their state now.
      restyle(spec_of("select", select(
        ERP_STATUSES,
        (state["cat_select"] ?? "Any status").to_s,
        state["cat_select_open"] == true,
        "cat_select_toggle", "cat_select_pick",
        {"key": "cat_select"}
      )), narrow),
      restyle(spec_of("combobox", combobox(ERP_DEMO_WH, (state["demo_wh"] ?? "").to_s, erp_dense(state).merge({
        "key": "cat_combo",
        "query": (state["demo_wh_query"] ?? "").to_s,
        "open": state["demo_wh_open"] == true,
        "at": state["demo_wh_at"] ?? -1,
        "on_toggle": "demo_wh_toggle", "on_change": "demo_wh_change", "on_pick": "demo_wh_pick",
        "on_key": "demo_wh_key", "on_submit": "demo_wh_submit"
      }))), narrow),
      # The same tags and the same events as the one under Inventory: a tag
      # field needs seven handlers, and a second copy of them would be a
      # second thing to keep right for no gain. Editing it here edits it
      # there, which is the truthful thing for a catalogue to show anyway.
      restyle(spec_of("tag_field", tag_field("Tags", state["inv_tags"] ?? [], (state["inv_tag_draft"] ?? "").to_s, {
        "key": "cat_tags",
        "hint": "Enter to add · Backspace to take the last one back",
        "suggest": tag_suggest(ERP_TAGS, state["inv_tags"] ?? [], (state["inv_tag_draft"] ?? "").to_s, TAG_SUGGEST_MAX),
        "at": state["inv_tag_at"] ?? -1,
        "open": state["inv_tag_open"] == true,
        "on_change": "inv_tag_draft",
        "on_submit": "inv_tag_commit",
        "on_key": "inv_tag_key",
        "on_remove": "inv_tag_drop",
        "on_pick": "inv_tag_pick",
        "on_focus": "inv_tag_focus",
        "on_blur": "inv_tag_blur"
      })), narrow)
    ]),
    spec_wide("file_drop", file_drop("Drop a file here", ERP_FILES_ACCEPT, "file_pick", {"key": "cat_drop", "hint": "or click to choose"})),
    spec_wide("markdown_editor", markdown_editor(erp_cat_md(state), md_edit_events("cat_md").merge({
      "width": erp_cat_md_px(lay),
      "key": "cat_md",
      "highlight": code_spans,
      "placeholder": "Write something, or press / for the list. \"## \" makes a heading and \"- \" a list; Enter starts a block."
    })))
  ])
end

# The editor's measure. A canvas and a picture are both drawn at the size
# the *server* chose (04 §6), so this is a number and not a percentage — and
# `max_width` would not do, because it does not constrain measurement and a
# paragraph that wraps would be laid out one line tall.
def erp_cat_md_px(lay)
  cmd_px = erp_content_px(lay) - 140
  cmd_px = 280 if cmd_px < 280
  cmd_px > 720 ? 720 : cmd_px
end

def erp_cat_md(state)
  state["cat_md"] ?? erp_cat_md_doc()
end

# The demonstration document, with an empty paragraph on the end: a document
# whose last block is a table is one there is nowhere to start typing in,
# and `/` is what this entry is for.
def erp_cat_md_doc()
  cmd_blocks = md_edit_parse(ERP_CAT_MD)
  {
    "blocks": md_edit_splice(cmd_blocks, cmd_blocks.length(), 0, [{
      "id": md_edit_fresh(cmd_blocks), "kind": "p", "t": ""
    }]),
    "focus": 0
  }
end

def erp_cat_md_step(state, what, params)
  set_key(state, "cat_md", markdown_editor_step(erp_cat_md(state), what, params))
end

def erp_feedback_card(state, lay)
  erp_card("Feedback", [badge("family", "info")], [
    muted("Everything that tells you something without being asked."),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      spec_of("badge", row({"gap": 2}, [badge("draft", "info"), badge("late", "danger"), badge("paid", "success"), badge("held", "warning")])),
      spec_of("chip", row({"gap": 2}, [chip("Lyon", "cat_say", {}), chip("excl. rebates", "cat_say", {})])),
      spec_of("avatar", avatar_group(ERP_DEMO_PEOPLE.slice(0, 2), {"size": 28, "max": 2})),
      spec_of("avatar_group", avatar_group(ERP_DEMO_PEOPLE, {"size": 28, "max": 4})),
      spec_of("spinner", spinner()),
      spec_of("progress", restyle(progress(0.62), {"width": 180}))
    ]),
    # The meters are the one specimen on this page that is worth seeing
    # move, so this is the sound itself rather than a still of it: the
    # same node, the same `level` event, the same handler as the release
    # card up on the dashboard.
    spec_wide("vu_meter", gallery_sound(state)),
    # The same meter, told five numbers instead of two.
    #
    # Nothing about `vu_meter` is stereo: it draws one strip per reading,
    # and the pair a `level` event carries is simply the commonest case. A
    # spectrum is the same drawing with more of them, and `labels` is what
    # stops five strips from all announcing themselves as "Level" to
    # somebody who cannot see the bars.
    #
    # These five are fixed, and deliberately so. The client reports what a
    # sound *is*, not what it is made of — there is no band data on the
    # wire, and inventing some here would make this page show a render of
    # something that never happened, which is the one thing it promises
    # not to do.
    spec_wide(
      "vu_meter — five bands, named",
      row({"gap": 5, "align": "end", "wrap": "wrap"}, [
        vu_meter([82, 64, 47, 31, 18], {
          "axis": "v",
          "peak": [88, 71, 55, 40, 26],
          "labels": ["60 Hz", "250 Hz", "1 kHz", "4 kHz", "12 kHz"],
          "marks": ["60", "250", "1k", "4k", "12k"]
        }),
        restyle(vu_meter([82, 64, 47, 31, 18], {
          "peak": [88, 71, 55, 40, 26],
          "labels": ["60 Hz", "250 Hz", "1 kHz", "4 kHz", "12 kHz"],
          "scale": false
        }), {"width": 240})
      ])
    ),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      restyle(spec_of("skeleton", column({"gap": 1}, [skeleton(180, 12), skeleton(140, 12), skeleton(160, 12)])), {"width": 200}),
      restyle(spec_of("stat", stat("Open invoices", "37", "128 940 € outstanding")), {"width": 220}),
      restyle(spec_of("stat_spark", stat_spark("Revenue", "412 380 €", "+8.4 %", erp_revenue()["line"], 150)), {"width": 240})
    ]),
    spec_wide("banner", banner("Three invoices are past due.", "warning", "Open the queue", "cat_say")),
    spec_wide("empty_state", empty_state("Nothing here yet", "When something arrives it will be listed here.", "Add one", "cat_say")),
    spec_wide("timeline", timeline(ERP_DEMO_EVENTS.slice(0, 3), {"key": "cat_tl"}))
  ])
end

def erp_structure_card(state, lay)
  erp_card("Structure and navigation", [badge("family", "info")], [
    muted("Everything that holds something else, and everything that says where you are."),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      restyle(spec_of("breadcrumb", breadcrumb([{"label": "Meridian", "path": "Dashboard"}, {"label": "Orders", "path": "Orders"}, {"label": "SO-24003", "path": "Orders"}], "cat_say")), {"width": 280}),
      restyle(spec_of("pagination", pagination(state["cat_page"] ?? 1, 9, "cat_page")), {"width": 260}),
      spec_of("stepper", stepper(["Quote", "Confirmed", "Picked", "Invoiced"], 2))
    ]),
    spec_wide("tabs", tabs(["Overview", "Lines", "History"], (state["cat_tab"] ?? "").to_s, "cat_tab", {"key": "cat_tabs"})),
    spec_wide("accordion", accordion([
      {"id": "a", "title": "What a component is", "children": [muted("Two functions: a handler and a view.")]},
      {"id": "b", "title": "What a node is", "children": [muted("A kind, a style, props, children.")]},
      {"id": "c", "title": "What a handler owns", "children": [muted("All of the state, and none of the drawing.")]}
    ], (state["cat_open"] ?? "").to_s, "cat_open")),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      restyle(spec_of("tooltip", tooltip("What this would say under the pointer")), {"width": 280}),
      restyle(spec_of("code_block", code_block("def price_tag(amount)\n  text(amount, {\"weight\": \"bold\"})\nend")), {"width": 360})
    ]),
    spec_wide("sheet, drawer, dialog and the palette", row({"gap": 2, "wrap": "wrap"}, [
      secondary_button("Open the queue", "sheet"),
      # The rail's own drawer only exists below `sm` -- above it the rail is
      # the navigation -- so a button here wired to `nav_toggle` could never
      # open anything. This one is the catalogue's own.
      secondary_button("Open the drawer", "cat_drawer"),
      # `lazy_toggle` toggles the id in `props`, and a plain button sends
      # none: the handbook's own button carries `{"id": "doc"}` and so must
      # this one, or it toggles nothing and looks broken.
      control({
        "key": "cat_handbook",
        "tone": "neutral",
        "on": {"click": "lazy_toggle"},
        "props": {"id": "doc"},
        "a11y": {"role": "button", "label": "Open the handbook"},
        "shape": {"min_height": control_px("md", "cozy")},
        "c": [text("Open the handbook", {"weight": "semibold", "size": 1})]
      }),
      secondary_button("Open the palette", "palette_toggle"),
      secondary_button("Keyboard shortcuts", "shortcuts_open")
    ]))
  ])
end

# Everything that names a moment. They share the New order form's state and
# events rather than carrying a second copy: a date field needs a value, a
# month, an open flag and three handlers, and two sets of them would be two
# things to keep right for no gain.
def erp_dates_card(state, lay)
  dt_narrow = {"width": lay["wide"] ? 260 : "100%"}
  erp_card("Dates and times", [badge("family", "info")], [
    muted("A picker is a field with a panel under it. The server owns `open`, the month on show, and what has been picked."),
    row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"}, [
      restyle(date_field(erp_dense(state).merge({
        "label": "Delivery date", "value": state["nf_date"], "month": state["nf_date_month"],
        "open": state["nf_date_open"] == true, "on_toggle": "nf_date_toggle",
        "on_pick": "nf_date_pick", "on_nav": "nf_date_nav", "key": "cat_date"
      })), dt_narrow),
      restyle(date_range_field(erp_dense(state).merge({
        "label": "Delivery window", "start": state["range_start"], "finish": state["range_end"],
        "month": state["range_month"], "open": state["range_open"] == true,
        "on_toggle": "range_toggle", "on_pick": "range_pick", "on_nav": "range_nav",
        "placeholder": "Any day", "key": "cat_range_d"
      })), dt_narrow),
      restyle(datetime_field(erp_dense(state).merge({
        "label": "Pickup slot", "value": state["nf_slot"], "time": state["nf_slot_time"],
        "month": state["nf_slot_month"], "open": state["nf_slot_open"] == true,
        "hour_open": state["nf_slot_hour_open"] == true, "min_open": state["nf_slot_min_open"] == true,
        "on_toggle": "nf_slot_toggle", "on_pick": "nf_slot_pick", "on_nav": "nf_slot_nav",
        "on_hour_toggle": "nf_slot_hour_toggle", "on_min_toggle": "nf_slot_min_toggle",
        "on_hour": "nf_slot_hour", "on_min": "nf_slot_min", "key": "cat_slot"
      })), dt_narrow)
    ]),
    spec_of("time_select", time_select(
      (state["nf_slot_time"] ?? "09:00").to_s,
      state["nf_slot_hour_open"] == true, state["nf_slot_min_open"] == true,
      "nf_slot_hour_toggle", "nf_slot_min_toggle", "nf_slot_hour", "nf_slot_min"
    )),
    spec_of("calendar", calendar(
      (state["nf_date_month"] ?? "2026-09").to_s,
      (state["nf_date"] ?? "").to_s == "" ? [] : [state["nf_date"]],
      "", "", "nf_date_pick", "nf_date_nav"
    ))
  ])
end

def erp_data_card(state, lay)
  dg_items = ERP_TAGS.map(fn(t) { {"id": t, "label": t} })
  erp_card("Data", [badge("family", "info")], [
    muted("Everything that shows more than one of something."),
    spec_wide("data_grid", data_grid(
      gallery_grid_visible_columns(lay["w"]),
      state["grid_rows"],
      state["grid_row"].present? ? {"row": state["grid_row"], "col": state["grid_col"]} : {},
      {},
      state["grid_sort"].present? ? {"col": state["grid_sort"], "dir": state["grid_dir"]} : {},
      "grid_select", "grid_sort", "grid_change", "grid_key"
    )),
    row({"gap": 5, "wrap": "wrap", "align": "start", "width": "100%"}, [
      restyle(spec_of("tree_view", tree_view(erp_files_tree_nodes(state, ""), state["folder_open"] ?? ["all"], "folder_toggle", 0)), {"width": 240}),
      restyle(spec_of("multi_select_list", multi_select_list(dg_items, erp_cat_pick(state), "cat_pick", {"key": "cat_msl", "height": 160})), {"width": 260}),
      restyle(spec_of("list", list({"height": 160, "width": 240, "gap": 0}, 26, ERP_DEMO_ROWS.map(fn(r) {
        row({"gap": 2, "align": "center", "pad": [0, 2, 0, 2], "height": 26}, [text(r["Customer"], {"grow": 1, "clamp": 1}), muted(r["Status"])])
      }))), {"width": 260})
    ]),
    spec_wide("split_pane", split_pane({
      "key": "cat_split_pane",
      "dir": "row",
      "fraction": state["cat_pane"] ?? 500,
      "size": lay["wide"] ? 700 : 320,
      "cross": 140,
      "min_a": 120,
      "min_b": 120,
      # Ten rather than the default six: the bar is the only place the resize
      # cursor lives when nothing is being dragged, and six pixels is a
      # target you have to aim at.
      "bar": 10,
      "on_drag": "cat_pane",
      # `split_event` keeps the drag flag under `<name>_drag`, and the bar
      # only follows a pointer that is down: without handing that flag back
      # the divider never moves.
      "dragging": state["cat_pane_drag"],
      "label": "Resize the panes",
      # A pane is a function of its own width, not a node: `split_panel`
      # calls `build(px)` so the content can answer the size it was given
      # rather than the size of the window.
      "a": fn(px) { card({"gap": 1, "grow": 1}, [muted("Left"), text(px.to_s + " px wide, and it was told so.", {})]) },
      "b": fn(px) { card({"gap": 1, "grow": 1}, [muted("Right"), text("Drag the bar between them.", {})]) }
    })),
    spec_wide("expandable_row and tree_table are above; diff_view too", muted("See More catalogue."))
  ])
end

# The things everything else is made of.
def erp_basics_card(state, lay)
  erp_card("Text and icons", [badge("family", "info")], [
    muted("The primitives. `text` takes a size from the scale, and only `fg` inherits -- which is why a label takes its size from its own style and not from the control around it."),
    row({"gap": 5, "wrap": "wrap", "align": "start", "width": "100%"}, [
      spec_of("h1", h1("Heading one")),
      spec_of("h2", h2("Heading two")),
      spec_of("text", text("Body text", {})),
      spec_of("muted", muted("Muted text")),
      spec_of("kbd", row({"gap": 1}, [kbd("Ctrl"), kbd("K")]))
    ]),
    spec_wide("icon — every name the client draws", row({"gap": 4, "wrap": "wrap", "align": "start", "width": "100%"},
      ERP_ICON_NAMES.map(fn(n) {
        column({"gap": 1, "align": "center", "width": 76, "shrink": 0}, [
          icon(n, {"width": 20, "height": 20, "fg": "text.default"}),
          text(n, {"size": 0, "fg": "text.muted", "clamp": 1})
        ])
      })
    ))
  ])
end

# Written in Tailwind's classes, and nothing else.
#
# Every style on this card is a `tw()` string — the stacked list, the badges,
# the buttons — so it is the specimen for `eui_builders_tw.sl` the way the
# cards above are for the rest of the catalogue. The class strings are printed
# beside what they drew, because the point is that a person who has written a
# Tailwind page can read them without being told what they became.
ERP_TW_PEOPLE = [
  {"name": "Leslie Alexander", "mail": "leslie@meridian.test", "role": "Co-founder, CEO", "state": "Active", "tone": "accent.base"},
  {"name": "Michael Foster", "mail": "michael@meridian.test", "role": "Head of sales", "state": "Active", "tone": "info.base"},
  {"name": "Dries Vincent", "mail": "dries@meridian.test", "role": "Warehouse", "state": "Invited", "tone": "success.base"}
]

# Whether the Soli this process runs on encodes protocol 6's gradients and
# pulse/bounce. Asked once, through `eui_render` — the same `style_record` a
# session's frames go through — so the answer is the encoder's and not a
# version number read somewhere else. The deploy pins one Soli and the server
# may run another; this is what keeps the card from stopping a session there.
TW_V6_PROBE = {}

def tw_encoder_speaks_v6(classes)
  return TW_V6_PROBE["ok"] unless TW_V6_PROBE["ok"].nil?
  v6_style = tw_style(classes + " animate-pulse animate-bounce")
  v6_frame = eui_render({"k": "box", "s": v6_style, "c": []}) rescue nil
  TW_V6_PROBE["ok"] = !v6_frame.nil?
  TW_V6_PROBE["ok"]
end

def erp_tailwind_card(state, lay)
  tw_row_classes = "items-center gap-4 w-full px-4 py-4 border-b border-gray-200 hover:bg-gray-50 transition"
  tw_badge_on = "rounded-md bg-green-50 px-2 py-1 ring-1 ring-green-600/20"
  tw_badge_off = "rounded-md bg-yellow-50 px-2 py-1 ring-1 ring-yellow-600/20"
  tw_list = ERP_TW_PEOPLE.map(fn(twp) {
    twp_on = twp["state"] == "Active"
    row({"tw": tw_row_classes}, [
      initial_avatar(twp["name"].substring(0, 1), twp["tone"], 40),
      column({"tw": "flex-col gap-1 grow min-w-0"}, [
        text(twp["name"], tw_style("text-sm font-semibold text-gray-900")),
        text(twp["mail"], tw_style("text-xs text-gray-500 truncate"))
      ]),
      text(twp["role"], tw_style("text-sm text-gray-500")),
      row({"tw": twp_on ? tw_badge_on : tw_badge_off}, [
        text(twp["state"], tw_style(twp_on ? "text-xs font-medium text-green-700" : "text-xs font-medium text-yellow-800"))
      ])
    ])
  })
  tw_invite = control({
    "key": "tw_invite",
    "tw": "rounded-md bg-indigo-600 px-3 py-2 text-white shadow-sm hover:bg-indigo-500 active:bg-indigo-700",
    "on": {"click": "cat_say"},
    "a11y": {"role": "button", "label": "Invite"},
    "c": [text("Invite", tw_style("text-sm font-semibold"))]
  })
  tw_export = control({
    "key": "tw_export",
    "tw": "rounded-md bg-white px-3 py-2 text-gray-900 shadow-sm ring-1 ring-gray-300 hover:bg-gray-50",
    "on": {"click": "cat_say"},
    "a11y": {"role": "button", "label": "Export"},
    "c": [text("Export", tw_style("text-sm font-semibold"))]
  })
  # A gradient (eui 02 §5.3) and the two animations that are only the
  # client's clock (03 §5): a skeleton that pulses and an arrow that bounces,
  # neither of which the server hears about again once they are sent.
  #
  # All three are protocol 6, and a Soli older than the one that encodes them
  # refuses the style outright — which stopped the whole session the first
  # time this card met a server running a released Soli. So the card asks the
  # encoder it is actually running on, and says so when the answer is no.
  tw_banner_classes = "bg-gradient-to-r from-indigo-600 via-info to-[#ff80b5]"
  tw_v6 = tw_encoder_speaks_v6(tw_banner_classes)
  tw_banner_look = tw_v6 ? tw_banner_classes : "bg-indigo-600"
  tw_banner = column({"tw": "flex-col gap-1 w-full rounded-lg px-6 py-5 shadow-sm " + tw_banner_look}, [
    text("Gradients, pulse and bounce", tw_style("text-lg font-semibold text-white")),
    text(tw_v6 ? tw_banner_classes : "This server's Soli predates gradients, pulse and bounce: drawn plain.", tw_style("font-mono text-xs text-white"))
  ])
  tw_waiting = row({"tw": "items-center gap-4 w-full px-4 py-3 rounded-lg bg-white ring-1 ring-gray-900/5"}, [
    column({"tw": "flex-col gap-2 grow" + (tw_v6 ? " animate-pulse" : "")}, [
      row({"tw": "h-3 w-2/3 rounded bg-gray-200"}, []),
      row({"tw": "h-3 w-1/2 rounded bg-gray-200"}, [])
    ]),
    row({"tw": "items-center justify-center size-8 rounded-full bg-indigo-600 shadow-sm" + (tw_v6 ? " animate-bounce" : "")}, [icon("arrow_down", tw_style("size-4 text-white"))])
  ])
  erp_card("Tailwind classes", [badge("tw()", "info")], [
    muted("The same look, written the way a Tailwind page writes it. tw(\"...\") turns the classes into a style hash and the hover: and active: ones into local states."),
    tw_banner,
    tw_waiting,
    column({"tw": "flex-col w-full rounded-lg bg-white ring-1 ring-gray-900/5 shadow-sm overflow-hidden"}, [
      row({"tw": "items-center gap-3 w-full px-4 py-4 border-b border-gray-200"}, [
        column({"tw": "flex-col gap-1 grow"}, [
          text("Team", tw_style("text-base font-semibold text-gray-900")),
          text("Who can see the orders, and who can change them.", tw_style("text-sm text-gray-500"))
        ]),
        tw_export,
        tw_invite
      ])
    ].concat(tw_list)),
    column({"tw": "flex-col gap-1 w-full"}, [
      text(tw_row_classes, tw_style("font-mono text-xs text-gray-500")),
      text(tw_badge_on, tw_style("font-mono text-xs text-gray-500"))
    ])
  ])
end

def erp_catalogue_section(state, lay)
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [
      erp_basics_card(state, lay),
      erp_tailwind_card(state, lay),
      erp_actions_card(state, lay),
      erp_inputs_card(state, lay),
      erp_dates_card(state, lay),
      erp_structure_card(state, lay),
      erp_data_card(state, lay),
      erp_feedback_card(state, lay),
      erp_catalogue2_card(state, lay),
      erp_shapes_card(state, lay),
      erp_notation_card(state, lay)
    ]
  )
end

# What only reads as itself next to something else.
#
# Everything that stands alone is in a family card above; what is left here
# are the three that need a table around them and the three that are one
# tool between them. Keeping a second copy of the split button beside its
# first was not a catalogue, it was a page rendering every widget twice --
# and on a page that rebuilds entirely on every pointer event, twice is what
# you feel in your hand when you drag something.
def erp_catalogue2_card(state, lay)
  c2_lines = ERP_DEMO_LINES.map(fn(l) {
    expandable_row(
      "demo_row_" + l["id"],
      [l["ref"], l["who"], l["amount"]],
      lay["wide"] ? [140, 200, 100] : [110, 120, 90],
      (state["demo_rows"] ?? []).includes?(l["id"]),
      "demo_row",
      [column({"gap": 1, "width": "100%"}, (l["lines"] ?? []).map(fn(x) { muted(x) }))],
      {"props": {"id": l["id"]}, "label": l["ref"]}
    )
  })
  c2_rows = column({"gap": 1}, [
    muted("expandable_row"),
    column({"gap": 0, "width": "100%"}, [table_header(["Order", "Customer", "Amount"], lay["wide"] ? [140, 200, 100] : [110, 120, 90])].concat(c2_lines))
  ])
  c2_bom = column({"gap": 1}, [
    muted("tree_table"),
    tree_table(
      ["Part", "Qty", "Unit"],
      lay["wide"] ? [260, 80, 100] : [180, 60, 80],
      ERP_DEMO_BOM,
      state["demo_tree"] ?? [],
      "demo_tree",
      0,
      {"key": "bom", "label": "Bill of materials"}
    )
  ])
  c2_patch = column({"gap": 1}, [
    muted("diff_view"),
    diff_view(ERP_DEMO_DIFF, {"key": "demo_diff", "label": "erp_files.sl"})
  ])
  erp_card(
    "Together",
    [badge("new", "success")],
    [
      muted("A row that opens, a table that nests, a patch read as one column -- and below them the three that are one tool: a filter builder, the views that remember a question, and the bar over the rows it found."),
      c2_rows,
      c2_bom,
      c2_patch,
      erp_demo_query(state, lay)
    ]
  )
end


def erp_kpis(state, lay)
  row(
    {"gap": 3, "width": "100%", "wrap": "wrap"},
    [
      tile(200, stat_spark("Revenue, month to date", "412 380 €", "+8.4 % on August", erp_revenue()["line"], 150)),
      tile(200, stat("Orders", "1 284", "63 open · 9 late")),
      tile(200, stat("Open invoices", "37", "128 940 € outstanding")),
      tile(200, erp_margin_card())
    ]
  )
end

# The one KPI that is not a `stat`: it carries a tooltip, and `stat` takes
# three strings rather than three nodes on purpose.
def erp_margin_card
  card(
    {"gap": 1, "width": "100%"},
    [
      row({"gap": 2, "align": "center"}, [muted("Gross margin"), tooltip("Before rebates")]),
      text("31.6 %", {"size": 6, "weight": "bold"}),
      text("target 30.0 %", {"fg": "text.muted", "size": 0})
    ]
  )
end

def erp_target(state, lay)
  bar = lay["wide"] ? row(
    {"gap": 3, "align": "center", "width": "100%"},
    [progress(0.62), progress_legend()]
  ) : column({"gap": 2, "width": "100%"}, [progress(0.62), progress_legend()])
  erp_card(
    "Quarter target",
    [muted("Q3 2026 · 2 480 000 €")],
    [bar, divider(), stepper(["Quote", "Confirmed", "Picked", "Invoiced"], 2)]
  )
end

def erp_activity_card(state, lay)
  rows = erp_activity().map(fn(entry) {
    row(
      {"gap": 3, "align": "center", "width": "100%"},
      [
        initial_avatar(entry["initial"], entry["tone"], 28),
        column(
          {"gap": 0, "grow": 1},
          [text(entry["who"], {"weight": "semibold", "size": 1}), muted(entry["what"])]
        ),
        # Not `muted`: a clock face is the one thing in the row that must
        # keep its width. Left shrinkable it was squeezed by the line beside
        # it and broken mid-number — "07:4" over "8".
        text(entry["when"], {"fg": "text.muted", "size": 1, "shrink": 0})
      ]
    )
  })
  card(
    erp_panel_style(lay),
    [row({"gap": 3, "align": "center"}, [
      text("Today", {"weight": "bold", "grow": 1}),
      badge("live", "success")
    ])].concat(rows)
  )
end

def erp_pipeline_card(state, lay)
  widths = [150, 60, 110]
  stages = [
    ["Quotes", "18", "84 200 €"],
    ["Confirmed", "24", "301 450 €"],
    ["Picked", "12", "96 800 €"],
    ["Invoiced", "9", "42 110 €"]
  ]
  body = stages.map(fn(stage) { table_row("pl-" + stage[0], stage, widths) })
  card(
    erp_panel_style(lay),
    [
      text("Pipeline", {"weight": "bold"}),
      table_header(["Stage", "Orders", "Value"], widths)
    ].concat(body)
  )
end

# Nothing of the forecast exists until it is asked for: `lazy` does not call
# the thunk, so the skeletons cost three boxes and the figures cost nothing.
def erp_forecast(state, lay)
  shown = state["shown"] ?? []
  running = shown.includes?("forecast")
  placeholder = column(
    {"gap": 2, "width": "100%"},
    [skeleton(320, 12), skeleton(280, 12), skeleton(300, 12)]
  )
  erp_card(
    "Forecast",
    [secondary_button(running ? "Clear" : "Run forecast", "forecast_toggle")],
    [lazy("forecast", shown, placeholder, fn() { erp_forecast_body(state, lay) })]
  )
end

def erp_forecast_body(state, lay)
  cells = [
    stat("October", "438 000 €", "+6.2 %"),
    stat("November", "451 500 €", "+3.1 %"),
    stat("December", "402 900 €", "−10.8 %")
  ]
  column(
    {"gap": 3, "width": "100%"},
    [
      lay["roomy"] ? row({"gap": 3, "width": "100%"}, cells) : column({"gap": 3, "width": "100%"}, cells),
      muted("Seasonal model, fitted on 36 months. Nothing here is advice.")
    ]
  )
end

# The release note, and the two media nodes. They draw nothing and play
# nothing until they are asked to, which is why a page can carry them.
def erp_release(state, lay)
  media = [gallery_video(state), gallery_sound(state)]
  erp_card(
    "Release 24.3",
    [badge("new", "info")],
    [
      muted("Stock counts reconcile nightly. The walkthrough is ninety seconds."),
      lay["wide"] ? row({"gap": 5, "align": "start"}, media) : column({"gap": 4}, media)
    ]
  )
end

# ---- Orders ----------------------------------------------------------------

def erp_orders_section(state, lay)
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [
      erp_filters(state, lay),
      erp_orders_card(state, lay),
      erp_order_detail(state, lay),
      erp_invoices_card(state, lay)
    ]
  )
end

# Which orders survive the filter bar. Pure, so the count under the table and
# the rows in it cannot disagree.
def erp_orders_rows(state)
  rows = erp_orders(63)
  needle = (state["search"] ?? "").strip().downcase()
  rows = rows.filter(fn(o) {
    o["ref"].downcase().includes?(needle) || o["customer"].downcase().includes?(needle)
  }) unless needle == ""
  status = state["select_value"] ?? "Any status"
  rows = rows.filter(fn(o) { o["status"] == status }) unless status == "Any status"
  rows = rows.filter(fn(o) { o["status"] != "Invoiced" }) if state["unpaid"] == true
  erp_sorted(rows, state["sort_by"] ?? "Due date")
end

def erp_sorted(rows, by)
  return grid_sort_rows(rows, "total", "desc") if by == "Amount"
  return grid_sort_rows(rows, "customer", "asc") if by == "Customer"

  grid_sort_rows(rows, "due", "asc")
end

def erp_page_of(rows, page)
  first = (page - 1) * ERP_PER_PAGE
  last = first + ERP_PER_PAGE
  last = rows.length() if last > rows.length()
  return [] if first >= last

  range(first, last).map(fn(i) { rows[i] })
end

def erp_pages(rows)
  pages = int((rows.length() + ERP_PER_PAGE - 1) / ERP_PER_PAGE)
  pages < 1 ? 1 : pages
end

# The filter bar. Every control here owns one key of the state and nothing
# else, which is why the chips underneath can be built from the state alone.
# The viewer's density, as a field's options hash. Every faux field — a
# select, a date field, a multi_select — needs it to stand as tall as the real
# text field beside it, because the client gives a real one a floor of one
# control and gives a box built to look like one no way to ask for the same.
def erp_dense(state)
  {"density": erp_layout(state)["density"]}
end

def erp_filters(state, lay)
  controls = [
    column(
      {"gap": 1},
      [
        muted("Status"),
        combobox(
          ERP_STATUSES,
          state["select_value"],
          erp_dense(state).merge({
            "query": state["combo_query"] ?? "",
            "open": state["select_open"] == true,
            "at": state["combo_at"] ?? -1,
            "on_toggle": "select_toggle",
            "on_change": "combo_change",
            "on_pick": "select_pick",
            "on_key": "combo_key",
            "on_submit": "combo_submit",
            "on_close": "select_close",
            "label": "Status",
            "key": "erp_status"
          })
        )
      ]
    ),
    column(
      {"gap": 1, "width": 240},
      [date_range_field(erp_dense(state).merge({
        "label": "Delivery window",
        "start": state["range_start"],
        "finish": state["range_end"],
        "month": state["range_month"],
        "open": state["range_open"] == true,
        "on_toggle": "range_toggle",
        "on_pick": "range_pick",
        "on_nav": "range_nav",
        "placeholder": "Any day",
        "hint": "Two clicks: a start, then an end"
      }))]
    ),
    column(
      {"gap": 1},
      [
        muted("Sort by"),
        radio_group(
          ["Due date", "Amount", "Customer"],
          state["sort_by"],
          "sort_pick",
          {"name": "ordersort", "direction": "row", "label": "Sort orders by"}
        )
      ]
    ),
    column(
      {"gap": 2},
      [
        checkbox("Only unpaid", state["unpaid"] == true, "unpaid", {"id": "unpaid"}),
        switch("Group by customer", state["group"] == true, "group", {"id": "group"})
      ]
    )
  ]
  card(
    {"gap": 3, "width": "100%"},
    [
      row({"gap": 5, "align": "start", "wrap": "wrap", "width": "100%"}, controls),
      divider(),
      row({"gap": 2, "align": "center", "wrap": "wrap"}, erp_filter_chips(state))
    ]
  )
end

# What is currently narrowing the list, as chips. The ones that can be
# dropped carry the key they would clear; "63 orders" cannot be dropped, so
# it has no ×.
def erp_filter_chips(state)
  chips = [chip(str(erp_orders_rows(state).length()) + " matching", "", {})]
  status = state["select_value"] ?? "Any status"
  chips = chips.concat([chip(status, "chip_drop", {"key": "select_value"})]) unless status == "Any status"
  chips = chips.concat([chip("unpaid only", "chip_drop", {"key": "unpaid"})]) if state["unpaid"] == true
  chips = chips.concat([chip("grouped", "chip_drop", {"key": "group"})]) if state["group"] == true
  chips = chips.concat([chip("“" + state["search"] + "”", "chip_drop", {"key": "search"})]) unless (state["search"] ?? "") == ""
  window = state["range_start"] ?? ""
  chips = chips.concat([chip(window + " →", "chip_drop", {"key": "range"})]) unless window == ""
  chips
end

def erp_order_widths(lay)
  return [110, 190, 110, 110, 100] if lay["rail"]
  return [110, 170, 110, 100] if lay["wide"]

  [110, 110]
end

def erp_order_labels(lay)
  return ["Order", "Customer", "Status", "Due", "Amount"] if lay["rail"]
  return ["Order", "Customer", "Status", "Amount"] if lay["wide"]

  ["Order", "Amount"]
end

def erp_order_values(order, lay)
  return [order["ref"], order["customer"], order["status"], order["due"], order["amount"]] if lay["rail"]
  return [order["ref"], order["customer"], order["status"], order["amount"]] if lay["wide"]

  [order["ref"], order["amount"]]
end

# A table row is a plain row of text; making one answer the pointer is three
# keys on the node it already returns, and keeps the widths and the hairline
# the header agreed on.
def erp_order_row(order, state, lay)
  line = table_row(order["ref"], erp_order_values(order, lay), erp_order_widths(lay))
  line["on"] = {"click": "order_pick"}
  line["p"] = {"ref": order["ref"]}
  line["s"]["cursor"] = "pointer"
  line["s"]["bg"] = "info.subtle" if state["order_sel"] == order["ref"]
  ctx = state["order_ctx"] == true && state["order_sel"] == order["ref"]
  context_menu(line, ["Duplicate", "Print", "Delete"], ctx, "order_ctx", "row_action", {"on_close": "order_ctx_close"})
end

def erp_orders_card(state, lay)
  rows = erp_orders_rows(state)
  pages = erp_pages(rows)
  page = state["page"] ?? 1
  page = pages if page > pages
  body = erp_page_of(rows, page).map(fn(order) { erp_order_row(order, state, lay) })
  # Not `table`: `table()` is the builder at line 260 and a bare assignment
  # rebinds it for everything that runs after.
  grid = rows.length() == 0 ? empty_state(
    "Nothing matches",
    "No order answers those filters. Clear them to see all sixty-three.",
    "Clear filters",
    "clear_filters"
  ) : column(
    {"gap": 0, "width": "100%"},
    [table_header(erp_order_labels(lay), erp_order_widths(lay))].concat(body)
  )
  erp_card(
    "Orders",
    [
      loading_button("Export", "export", "export"),
      button("New order", "order_new")
    ],
    [grid, muted("Right-click a row for Duplicate, Print, Delete."), row({"gap": 3, "align": "center", "justify": "center"}, [pagination(page, pages, "page")])]
  )
end

# What one order is made of, and the menu that acts on it. The menu is a
# `popover` rather than a dialog because it is a list of verbs, not a
# question — and it is the server that says whether it is down.
def erp_order_detail(state, lay)
  ref = state["order_sel"] ?? ""
  return card({"gap": 2, "width": "100%"}, [
    muted("Pick an order above to see its lines.")
  ]) if ref == ""

  widths = lay["wide"] ? [110, 170, 70, 100, 110] : [110, 110]
  labels = lay["wide"] ? ["SKU", "Part", "Qty", "Unit", "Total"] : ["SKU", "Total"]
  lines = erp_lines(ref).map(fn(line) {
    values = lay["wide"] ? [line["sku"], line["part"], line["qty"], line["unit"], line["total"]] : [line["sku"], line["total"]]
    table_row(line["id"], values, widths)
  })
  actions = popover(
    icon_button("⋯", "row_menu", {"ref": ref}, {
      "icon": "more_h",
      "name": "Order actions",
      "key": "erp_row_menu",
      "expanded": state["order_menu"] == true
    }),
    [menu(["Duplicate", "Print", "Delete"], "row_action")],
    state["order_menu"] == true
  )
  erp_card(ref, [badge("Confirmed", "info"), actions], [table_header(labels, widths)].concat(lines))
end

# The invoices, in a grid that sorts by moving keyed rows and edits a cell
# in place. Eight of them: the point is the machinery, not the volume.
def erp_invoices_card(state, lay)
  erp_card(
    "Invoices",
    [muted(gallery_grid_caption(state))],
    [
      data_grid(
        gallery_grid_visible_columns(lay["w"]),
        state["grid_rows"],
        state["grid_row"].present? ? {"row": state["grid_row"], "col": state["grid_col"]} : {},
        state["grid_edit"] == true ? {
          "row": state["grid_row"],
          "col": state["grid_col"],
          "open": state["grid_menu"]
        } : {},
        state["grid_sort"].present? ? {"col": state["grid_sort"], "dir": state["grid_dir"]} : {},
        "grid_select",
        "grid_sort",
        "grid_change",
        "grid_key"
      ),
      muted("Click a cell to select it, again to edit it. " + bp(lay["w"]) + " viewport.")
    ]
  )
end

# The new order, in a sheet: every typed field the catalogue has, doing the
# job it was written for. Nothing is saved anywhere — "Create" raises a
# toast and closes, which is exactly as much as a demonstration should do.
def erp_new_order(state)
  tried = state["nf_tried"] == true
  fields = [
    text_field("Reference", state["nf_ref"], "nf_ref", {
      "required": true,
      "submitted": tried,
      "hint": "Yours, or leave it for the sequence"
    }),
    text_field("Customer", state["nf_customer"], "nf_customer", {"required": true, "submitted": tried}),
    email_field("Contact", state["nf_email"], "nf_email", {
      "required": true,
      "submitted": tried,
      "hint": "The confirmation goes here"
    }),
    number_field("Quantity", state["nf_qty"], "nf_qty", {
      "min": 1,
      "max": 999,
      "step": 5,
      "on_step": "nf_qty_step",
      "hint": "Pallets, not pieces"
    }),
    date_field(erp_dense(state).merge({
      "label": "Delivery date",
      "value": state["nf_date"],
      "month": state["nf_date_month"],
      "open": state["nf_date_open"] == true,
      "on_toggle": "nf_date_toggle",
      "on_pick": "nf_date_pick",
      "on_nav": "nf_date_nav",
      "hint": "Working days only, in theory"
    })),
    datetime_field(erp_dense(state).merge({
      "label": "Pickup slot",
      "value": state["nf_slot"],
      "time": state["nf_slot_time"],
      "month": state["nf_slot_month"],
      "open": state["nf_slot_open"] == true,
      "hour_open": state["nf_slot_hour_open"] == true,
      "min_open": state["nf_slot_min_open"] == true,
      "on_toggle": "nf_slot_toggle",
      "on_pick": "nf_slot_pick",
      "on_nav": "nf_slot_nav",
      "on_hour_toggle": "nf_slot_hour_toggle",
      "on_min_toggle": "nf_slot_min_toggle",
      "on_hour": "nf_slot_hour",
      "on_min": "nf_slot_min"
    })),
    textarea_field("Notes", state["nf_notes"], "nf_notes", {
      "rows": 3,
      "hint": "Anything the warehouse should read"
    })
  ]
  sheet(
    "right",
    [
      h2("New order"),
      muted("Nothing here is written anywhere."),
      form(fields, "Create", "order_create")
    ],
    {"label": "New order", "on_close": "order_close"}
  )
end

# ---- Customers -------------------------------------------------------------

def erp_customers_section(state, lay)
  return column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [erp_customer_split(state, lay)]
  ) if lay["wide"]

  # Narrow: the list *or* the detail, because a split pane at 500 px is two
  # columns of nothing. Which makes this the one place in the application that
  # is a **stack** rather than a set of siblings — you go *into* a customer and
  # come back out — so it is the one that pushes and pops.
  #
  # Neither page is told which way the other went. The detail arrives from the
  # trailing edge and the list from the leading one, and whichever is leaving
  # takes the mirror of the one arriving (03 §5.2): going in, the list slides
  # off towards leading; coming back, the detail slides off towards trailing.
  # One direction each, and the push and the pop fall out of it.
  deep = (state["cust_sel"] ?? "") != ""
  motion = (state["page_motion"] ?? "none") == "none" ? "none" : (deep ? "trailing" : "leading")
  column(
    {"gap": 3, "width": "100%"},
    [nav_page(
      deep ? "cust:detail" : "cust:list",
      # Opaque for the same reason the section pages are: the list and the
      # detail cross over the same rectangle, and glass over glass is not a
      # slide, it is two pages at once.
      restyle(deep ? erp_customer_detail(state, lay, 0) : erp_customer_list(state, 0), {"bg": "surface.base"}),
      {"motion": motion}
    )]
  )
end

def erp_customer_split(state, lay)
  extent = gallery_split_extent(state)
  erp_card("Customers", [muted("14 accounts · 3 owners")], [split_pane({
    "key": "gsplit",
    "dir": "row",
    "size": extent,
    "cross": 560,
    "fraction": state["split_x"],
    "min_a": 220,
    "min_b": 260,
    "on_drag": "split_x",
    "dragging": state["split_x_drag"],
    "label": "Resize the account list",
    "a": fn(px) { erp_customer_list(state, px) },
    "b": fn(px) { erp_customer_detail(state, lay, px) }
  })])
end

def erp_customer_list(state, px)
  selected = state["cust_sel"] ?? ""
  rows = erp_customers().map(fn(one) {
    line = row(
      {
        "gap": 3,
        "align": "center",
        "width": "100%",
        "pad": [1, 3, 1, 3],
        "radius": 1,
        "cursor": "pointer",
        "bg": one["id"] == selected ? "info.subtle" : "none"
      },
      [
        # 03 §5.3. Narrow, the list and the detail are two pages of a stack,
        # and this disc is the one thing on both of them: tapping the row
        # flies it from here into the detail's header rather than replacing
        # it with a bigger one somewhere else. Wide, the two are side by side
        # and nothing ever leaves, so there is no pair to make — and two live
        # nodes under one name is a name that means two things.
        #
        # On every row, because which row is about to be the one is not known
        # until it is tapped.
        px > 0 ? initial_avatar(one["initial"], one["tone"], 24) : shared_element("cust:" + one["id"], initial_avatar(one["initial"], one["tone"], 24)),
        column(
          {"gap": 0, "grow": 1},
          [text(one["name"], {"weight": "semibold", "size": 1}), muted(one["city"] + " · " + one["country"])]
        ),
        badge(one["tier"], one["tier"] == "Gold" ? "warning" : (one["tier"] == "Silver" ? "info" : "success"))
      ]
    )
    line["on"] = {"click": "cust_pick"}
    line["p"] = {"id": one["id"]}
    keyed("cu:" + one["id"], line)
  })
  column({"gap": 1, "width": "100%", "pad": [2, 0, 2, 0], "height": px > 0 ? 560 : "auto"}, [scroll({"grow": 1}, [column({"gap": 1, "width": "100%"}, rows)])])
end

def erp_customer_detail(state, lay, px)
  one = erp_customer(state["cust_sel"] ?? "C-101")
  tab = state["cust_tab"] ?? "Profile"
  body = erp_customer_profile(state, one, lay)
  body = erp_customer_invoices(state, one, lay) if tab == "Invoices"
  body = erp_customer_notes(state, one) if tab == "Notes"
  column(
    {"gap": 3, "width": "100%", "pad": [2, 3, 2, 3], "height": px > 0 ? 560 : "auto"},
    [
      row(
        {"gap": 3, "align": "center", "width": "100%"},
        [
          # Narrow, this is a page you went *into*, so it needs the way out
          # that a wide split does not. `back()` is the same request the
          # platform's own gesture makes (06 §1.3), run on the client first
          # so the page starts moving on the tap rather than after a round
          # trip — and then told to the server, which is what actually pops.
          px > 0 ? spacer_none() : back_button("nav_back"),
          # The other half of the pair the list row carries: same name, a
          # disc half again as large, somewhere else entirely on the page.
          px > 0 ? initial_avatar(one["initial"], one["tone"], 36) : shared_element("cust:" + one["id"], initial_avatar(one["initial"], one["tone"], 36)),
          column(
            {"gap": 0, "grow": 1},
            [text(one["name"], {"weight": "bold", "size": 3}), muted(one["owner"] + " · since " + one["since"])]
          ),
          badge(one["terms"], "info")
        ]
      ),
      tabs(["Profile", "Invoices", "Notes"], tab, "cust_tab"),
      scroll({"grow": 1}, [body])
    ]
  )
end

def erp_customer_profile(state, one, lay)
  cells = [
    stat("Open balance", erp_money(one["open"]), "on " + one["terms"]),
    stat("Orders", str(4 + erp_customer_index(one["id"])), "this quarter"),
    stat("Tier", one["tier"], "since " + one["since"])
  ]
  column(
    {"gap": 4, "width": "100%"},
    [
      lay["roomy"] ? row({"gap": 3, "width": "100%"}, cells) : column({"gap": 3, "width": "100%"}, cells),
      accordion(
        [
          {
            "id": "a",
            "title": "Contacts",
            "body": one["owner"] + " owns this account. Billing goes to accounts@" + one["id"].downcase() + ".test."
          },
          {
            "id": "b",
            "title": "Addresses",
            "body": "Invoices to " + one["city"] + "; deliveries to whichever plant the line names."
          },
          {
            "id": "c",
            "title": "Payment terms",
            "body": one["terms"] + ", reviewed each January. Over the limit, orders need a release."
          }
        ],
        state["open"],
        "toggle"
      ),
      column({"gap": 2, "width": "100%"}, [
        text("Sites", {"weight": "semibold"}),
        tree_view(erp_sites(one), state["tree_open"], "tree", 0)
      ])
    ]
  )
end

def erp_customer_invoices(state, one, lay)
  widths = [110, 110, 110]
  rows = range(0, 5).map(fn(i) {
    table_row(
      one["id"] + "-i" + str(i),
      ["FA-" + str(1200 + erp_customer_index(one["id"]) * 5 + i), erp_day(i * 11), erp_money(400 + i * 317)],
      widths
    )
  })
  column(
    {"gap": 0, "width": "100%"},
    [table_header(["Invoice", "Issued", "Amount"], widths)].concat(rows)
  )
end

def erp_customer_notes(state, one)
  column(
    {"gap": 3, "width": "100%"},
    [
      textarea_field("Account notes", state["cust_notes"], "cust_notes", {
        "rows": 5,
        "hint": "Kept for this session and nowhere else"
      }),
      muted("Last edited by " + one["owner"] + ".")
    ]
  )
end

# ---- Inventory -------------------------------------------------------------

def erp_inventory_section(state, lay)
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [erp_stock_card(state, lay), erp_reorder_card(state, lay), erp_shortages_card(state, lay)]
  )
end

# Ten thousand parts, of which the client is sent about thirty.
#
# A plain `list` would put all ten thousand in the tree — six nodes a row,
# sixty thousand ops — and a single batch may carry 65 535 (02 §6). So this
# is a *windowed* list (04 §7.1): the server says how many rows there are and
# how tall each is, sends the ones in view, and is told — as `inv_window` —
# when the view moves. Scrolling the ledger costs a window of rows however
# long the catalogue is, which is the whole argument for the kind.
ERP_STOCK_COUNT = 10000

ERP_ROW_PX = 22

# One height per row, built once: the list needs every row's height to know
# how far it scrolls, and ten thousand identical numbers is still ten
# thousand numbers to rebuild on each event.
ERP_STOCK_HEIGHTS = {}

def erp_stock_heights
  cached = ERP_STOCK_HEIGHTS["all"]
  return cached unless cached.nil?

  heights = range(0, ERP_STOCK_COUNT).map(fn(i) { ERP_ROW_PX })
  ERP_STOCK_HEIGHTS["all"] = heights
  heights
end

def erp_stock_widths(lay)
  lay["wide"] ? [110, 170, 110, 90, 90] : [110, 90]
end

def erp_stock_labels(lay)
  lay["wide"] ? ["SKU", "Part", "Warehouse", "On hand", "Price"] : ["SKU", "On hand"]
end

# The cells of one part. Text nodes and not a `table_row`, because the row *is*
# the control here: these are its children, with nothing in between to take the
# click or to add a second key.
def erp_stock_cells(part, lay)
  esc_widths = erp_stock_widths(lay)
  esc_values = lay["wide"] ? [
    part["sku"],
    part["name"],
    part["warehouse"],
    str(part["on_hand"]),
    part["price"]
  ] : [part["sku"], str(part["on_hand"])]
  range(0, esc_values.length()).map(fn(i) { text(esc_values[i], {"width": esc_widths[i], "size": 1}) })
end

# The column names, built by hand rather than with `table_header`, so that the
# gap, the padding and the 16 px the tick occupies are the same here as in a
# row. A header whose columns do not line up with the cells under them is
# worse than no header at all.
def erp_stock_header(lay)
  esh_labels = erp_stock_labels(lay)
  esh_widths = erp_stock_widths(lay)
  # 16 for the tick and 3 for the rule down a chosen row's left edge, which is
  # reserved at rest and so shifts every cell by three whether it is coloured
  # or not.
  esh_cells = [node("box", {"width": 19, "shrink": 0}, [])]
  esh_cells = esh_cells.concat(range(0, esh_labels.length()).map(fn(i) {
    text(esh_labels[i], {"width": esh_widths[i], "weight": "semibold", "size": 1, "fg": "text.muted"})
  }))
  row(
    {
      "gap": 2,
      "pad": [0, 2, 0, 2],
      "height": ERP_ROW_PX,
      "align": "center",
      "width": "100%",
      "border": [0, 0, 1, 0],
      "border_color": "border.default"
    },
    esh_cells
  )
end

# Ten thousand rows, of which the server holds the thirty in view, and any
# number of them chosen.
#
# `row_shape` pins the height rather than letting the padding decide it. Row
# tops come from `heights` (04 §7.1) but a row that is present is measured at
# its content size and drawn at that top, so a row even a pixel taller than
# `ERP_ROW_PX` would creep over the one below it — and the scrollbar would come
# up short by the same amount, ten thousand times over.
#
# Selecting everything costs one boolean. The rows that scroll into view
# afterwards arrive already ticked, because the selection can answer for a row
# the server has never built.
def erp_stock_card(state, lay)
  erp_card(
    "Stock ledger",
    [badge("10 000 parts", "info"), secondary_button("Raise a purchase order", "stock_order")],
    [multi_select_window(
      fn(i) { erp_product(i) },
      ERP_STOCK_COUNT,
      state["inv_window"],
      selection_scoped(state["stock_sel"], "stock"),
      "stock_toggle",
      {
        "key": "stock",
        "label": "Stock ledger",
        "all_label": "Select every part in the ledger",
        "on_all": "stock_all",
        "on_clear": "stock_clear",
        "on_window": "inv_window",
        "item_height": ERP_ROW_PX,
        "heights": erp_stock_heights(),
        "height": 400,
        "head": [erp_stock_header(lay)],
        "row_shape": {"height": ERP_ROW_PX, "pad": [0, 2, 0, 2], "radius": 0},
        "row": fn(part, chosen) { erp_stock_cells(part, lay) }
      }
    )]
  )
end

# Picking leaves the panel open, which is the whole difference from `select`
# and is one line of a handler rather than anything in the widget.
def gallery_whs_pick(state, id)
  set_key(state, "inv_whs", selection_toggle(selection_scoped(state["inv_whs"], "whs"), id))
end

def gallery_stock_toggle(state, id)
  set_key(state, "stock_sel", selection_toggle(selection_scoped(state["stock_sel"], "stock"), id))
end

def gallery_stock_all(state)
  gk_sel = selection_scoped(state["stock_sel"], "stock")
  return set_key(state, "stock_sel", selection_none(gk_sel)) if selection_mark(gk_sel, ERP_STOCK_COUNT) == "all"

  set_key(state, "stock_sel", selection_all(gk_sel))
end

def gallery_stock_order(state)
  go_count = selection_count(selection_scoped(state["stock_sel"], "stock"), ERP_STOCK_COUNT)
  return erp_say(state, "Nothing is chosen, so there is nothing to order") if go_count == 0

  erp_say(state, "A purchase order for " + str(go_count) + " parts")
end

def erp_warehouse_options()
  ERP_WAREHOUSES.map(fn(name) { {"id": name, "label": name} })
end

def erp_reorder_card(state, lay)
  fields = [
    text_field("SKU", state["inv_sku"], "inv_sku", {"hint": "AX-0001 … AX-9999", "width": 200}),
    number_field("Quantity", state["inv_qty"], "inv_qty", {
      "min": 0,
      "max": 999,
      "step": 25,
      "on_step": "inv_qty_step",
      "width": 220
    }),
    column(
      {"gap": 1},
      [
        muted("Warehouse"),
        select_sized(
          ERP_WAREHOUSES,
          state["inv_wh"],
          state["inv_wh_open"] == true,
          "inv_wh_toggle",
          "inv_wh_pick",
          160,
          false,
          {"density": lay["density"]}
        )
      ]
    ),
    # The single and the multiple, side by side and over the same three names:
    # one warehouse the order is raised against, and any number it may be
    # drawn from. Same panel, same rows; what differs is that picking here
    # does not close it.
    column(
      {"gap": 1},
      [
        muted("Also draw from"),
        multi_select(
          erp_warehouse_options(),
          selection_scoped(state["inv_whs"], "whs"),
          state["inv_whs_open"] == true,
          "whs_toggle",
          "whs_pick",
          {
            "key": "whs",
            "label": "Other warehouses",
            "placeholder": "None",
            "min_width": 200,
            "density": lay["density"]
          }
        )
      ]
    ),
    column({"gap": 1, "width": 220}, [date_field(erp_dense(state).merge({
      "label": "Wanted by",
      "value": state["inv_date"],
      "month": state["inv_date_month"],
      "open": state["inv_date_open"] == true,
      "on_toggle": "inv_date_toggle",
      "on_pick": "inv_date_pick",
      "on_nav": "inv_date_nav",
      "placeholder": "Next delivery"
    }))])
  ]
  # The third of the three "several of something" fields in this card, and the
  # only one that will take a word nobody thought of. `tag_suggest` is what
  # narrows the panel and `erp_reorder_tags` is the whole of what the events
  # do to the list -- the field itself decides nothing.
  fields = fields.concat([
    column({"gap": 1, "width": 260}, [
      tag_field("Tags", state["inv_tags"] ?? [], state["inv_tag_draft"] ?? "", {
        "key": "inv_tags",
        "density": lay["density"],
        "hint": "Enter to add · Backspace to take the last one back",
        "suggest": tag_suggest(ERP_TAGS, state["inv_tags"] ?? [], state["inv_tag_draft"] ?? "", TAG_SUGGEST_MAX),
        "at": state["inv_tag_at"] ?? -1,
        "open": state["inv_tag_open"] == true,
        "take_focus": state["inv_tag_focus"] == true,
        "on_change": "inv_tag_draft",
        "on_submit": "inv_tag_commit",
        "on_key": "inv_tag_key",
        "on_remove": "inv_tag_drop",
        "on_pick": "inv_tag_pick",
        "on_focus": "inv_tag_focus",
        "on_blur": "inv_tag_blur"
      })
    ])
  ])
  erp_card(
    "Raise a purchase order",
    [],
    [
      row({"gap": 4, "align": "start", "wrap": "wrap", "width": "100%"}, fields),
      row({"gap": 2, "justify": "end", "width": "100%"}, [button("Send to supplier", "inv_send")])
    ]
  )
end

# How many of the short ones are worth showing. Six fills the card; the rest
# are what the ledger below is for.
ERP_SHORT_SHOWN = 6

# The parts under their reorder point, as selection items: `id` they already
# have (it is the SKU), `label` is what a screen reader gets, since the row
# itself is drawn from four separate nodes.
def erp_shortage_rows(limit)
  es_short = erp_products(60).filter(fn(part) { part["short"] })
  es_take = es_short.length() > limit ? limit : es_short.length()
  range(0, es_take).map(fn(i) {
    es_short[i].merge({"label": es_short[i]["name"] + ", " + es_short[i]["sku"] + ", " + es_short[i]["warehouse"]})
  })
end

# What is short, as a bar each: the figure that matters is how far under the
# line it is, and a number cannot show that at a glance. Tickable, because
# "order these four" is the only thing anyone does with a list like this.
#
# The rows come from `o["row"]`, so one is a name, a warehouse, a bar and a
# badge rather than a label — and nothing inside them carries a handler of its
# own. There is no bubbling (06 §2): the SKU used to be a link here, and a link
# in a row whose whole job is to be ticked is a dead patch in the middle of it.
# Choosing the part and pressing the button does what the link did.
def erp_shortages_card(state, lay)
  short = erp_shortage_rows(ERP_SHORT_SHOWN)
  erp_card(
    "Under the reorder point",
    [secondary_button("Draft a reorder", "short_reorder")],
    [multi_select_list(short, selection_scoped(state["short_sel"], "short"), "short_toggle", {
      "key": "short",
      "label": "Parts under their reorder point",
      "all_label": "Select every part shown",
      "on_all": "short_all",
      "on_clear": "short_clear",
      "row": fn(part, chosen) {
        [
          column(
            {"gap": 0, "width": 170},
            [
              text(part["name"], {"size": 1, "weight": "semibold"}),
              row({"gap": 2, "align": "center"}, [muted(part["sku"]), muted(part["warehouse"])])
            ]
          ),
          progress(part["on_hand"] * 1.0 / part["reorder"]),
          text(str(part["on_hand"]) + " / " + str(part["reorder"]), {
            "size": 1,
            "fg": "text.muted",
            "width": 64,
            "shrink": 0,
            "text_align": "end"
          }),
          badge(
            part["on_hand"] * 2 < part["reorder"] ? "critical" : "low",
            part["on_hand"] * 2 < part["reorder"] ? "danger" : "warning"
          )
        ]
      }
    })]
  )
end

# The header tick is tri-state, so one handler serves both halves of it: all
# but the last row chosen still reads as "some", and pressing it means "all".
def gallery_short_toggle(state, id)
  set_key(state, "short_sel", selection_toggle(selection_scoped(state["short_sel"], "short"), id))
end

def gallery_short_all(state)
  gs_total = erp_shortage_rows(ERP_SHORT_SHOWN).length()
  gs_sel = selection_scoped(state["short_sel"], "short")
  return set_key(state, "short_sel", selection_none(gs_sel)) if selection_mark(gs_sel, gs_total) == "all"

  set_key(state, "short_sel", selection_all(gs_sel))
end

def gallery_short_reorder(state)
  gr_total = erp_shortage_rows(ERP_SHORT_SHOWN).length()
  gr_count = selection_count(selection_scoped(state["short_sel"], "short"), gr_total)
  return erp_say(state, "Nothing is chosen, so nothing was ordered") if gr_count == 0

  erp_say(state, str(gr_count) + " parts queued for reorder")
end

# ---- Reports ---------------------------------------------------------------

def erp_reports_section(state, lay)
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [
      erp_month_end(state, lay),
      erp_schedule_card(state, lay),
      gallery_markdown(),
      erp_query_card(state)
    ]
  )
end

# Three questions the other fourteen charts cannot answer: where the orders
# are lost, what moved the balance, and how spread the picking times are.
def erp_shapes_card(state, lay)
  # Three across, then two, then one. A canvas is painted at the size the
  # *server* chose (04 §6), so the columns cannot be left to the layout: the
  # number of them is worked out here and each chart is drawn to fit.
  #
  # Derived from what a chart needs to stay readable rather than from a
  # breakpoint, because the rail comes and goes with the window and a page
  # that watched the window alone would put three charts in the space of two
  # the moment the sidebar appeared. `erp_inner_px` already accounts for it.
  sh_inner = erp_inner_px(lay)
  sh_gap = space_px(5, lay["density"])
  sh_min = 320
  sh_cols = 3
  sh_cols = 2 if sh_inner < 3 * sh_min + 2 * sh_gap
  sh_cols = 1 if sh_inner < 2 * sh_min + sh_gap
  sh_w = int((sh_inner - (sh_cols - 1) * sh_gap) / sh_cols)
  sh_h = 170
  # Alone on a row, a specimen takes the whole of it. `spec_of` sizes a cell
  # to the thing it shows — right when three sit side by side, wrong when one
  # is alone with six hundred pixels of nothing beside it.
  sh_spec = fn(name, node) { sh_cols == 1 ? spec_wide(name, node) : spec_of(name, node) }
  # The two that are not drawn to `sh_w`: a donut is square because a wheel
  # is, and a sparkline is a glance rather than a chart. Given a row to
  # themselves they take it — the donut keeps its wheel centred and bounded by
  # the height, and gains a legend the width of the row.
  sh_dw = sh_cols == 1 ? sh_w : sh_h
  sh_sw = sh_cols == 1 ? sh_w : 150
  sh_series = erp_revenue()
  # Frozen at tick 0. The catalogue shows what a shape looks like; the one
  # that moves is on the dashboard, because a `wake` belongs to the card that
  # asked for it and not to a page of specimens.
  sh_floor = erp_floor_window(0, 60)
  sh_rows = erp_regions()
  sh_names = erp_region_names()
  sh_weeks = erp_weeks()
  # Nineteen canvases is the most expensive thing on this page, and a page
  # rebuilds entirely on every event -- so with them always built, dragging
  # the range slider two cards up cost 39 ms a frame against 9 for the
  # dashboard. `lazy` is the answer the catalogue already had: built when
  # asked for, a button until then.
  erp_card("Charts", [badge("family", "info")], [
    muted("Every shape the catalogue draws. All of them are a `canvas` of paths (03 §1.1) -- no shader, no font, no asset fetch -- and every one takes its colours from roles, so they follow the viewer into dark mode."),
    lazy("on", state["cat_charts"] ?? [], secondary_button("Draw the nineteen charts", "cat_charts"), fn() {
    row({"gap": 5, "wrap": "wrap", "align": "start", "width": "100%"}, [
      sh_spec("chart_line", chart_line("cl", sh_series["line"], sh_w, sh_h, erp_days(sh_series["line"].length()))),
      sh_spec("chart_area", chart_area("ca", sh_series["area"], sh_w, sh_h, erp_days(sh_series["area"].length()))),
      sh_spec("chart_bar", chart_bar("cb", sh_series["bars"], sh_w, sh_h, erp_days(sh_series["bars"].length()))),
      sh_spec("chart_multi_line", chart_multi_line("cml", sh_rows, sh_names, sh_w, sh_h, sh_weeks)),
      sh_spec("chart_grouped_bar", chart_grouped_bar("cgb", sh_rows, sh_names, sh_weeks, sh_w, sh_h)),
      sh_spec("chart_stacked_bar", chart_stacked_bar("csb", sh_rows, sh_names, sh_weeks, sh_w, sh_h)),
      sh_spec("chart_ranked_bar", chart_ranked_bar("crb", erp_top_products(), sh_w, sh_h)),
      sh_spec("chart_diverging_bar", chart_diverging_bar("cdb", erp_variance(), sh_w, sh_h)),
      sh_spec("chart_dumbbell", chart_dumbbell("cdm", erp_lead_times(), sh_w, sh_h)),
      sh_spec("chart_donut", chart_donut("cdo", sh_series["mix"], erp_mix_labels(), sh_dw, sh_h)),
      sh_spec("chart_heatmap", chart_heatmap("chm", erp_load(), erp_load_cols(), erp_load_rows(), sh_w, 130)),
      sh_spec("chart_candle", chart_candle("cca", erp_sessions(), sh_w, sh_h)),
      sh_spec("chart_gantt", chart_gantt("cga", erp_plan(), sh_w, sh_h)),
      sh_spec("chart_funnel", chart_funnel("cfn", ERP_DEMO_FUNNEL, sh_w, sh_h)),
      sh_spec("chart_waterfall", chart_waterfall("cwf", ERP_DEMO_BRIDGE, sh_w, sh_h)),
      sh_spec("chart_box", chart_box("cbx", ERP_DEMO_SPREAD, sh_w, sh_h)),
      sh_spec("chart_sparkline", chart_sparkline(sh_series["line"], sh_sw, 40)),
      sh_spec("chart_stream", chart_stream(sh_floor, ERP_WAREHOUSES, sh_w, sh_h, erp_floor_labels(500, 60), ERP_FLOOR_TARGET, "Target")),
      sh_spec("chart_strip", chart_strip(erp_floor_totals(sh_floor, 60), ERP_FLOOR_CEILING, sh_w, 26))
    ]) })
  ])
end

# `score()`: LilyPond's input, engraved on the server into one canvas of
# fills. Built when asked for, like the charts above it -- three systems of
# notation are a few hundred paths, and the page rebuilds on every event.
def erp_notation_card(state, lay)
  nt_w = erp_inner_px(lay) - space_px(6, lay["density"]) * 2
  erp_card("Notation", [badge("family", "info")], [
    muted("A score from LilyPond's own input: noteheads, clefs, beams and slurs are canvas fills (03 §1.1, kind 5) cut from Emmentaler, LilyPond's own music font; spacing, stems, beam quanting and slur shapes follow LilyPond's rules."),
    lazy("on", state["cat_score"] ?? [], secondary_button("Engrave the three excerpts", "cat_score"), fn() {
    column({"gap": 5, "width": "100%"}, [
      spec_wide("score -- chorale, slur, beams", score("\\relative c' { \\key g \\major \\time 4/4 g'4( a b c) | d2 b4 g | e'8[ d c b] a4 fis | g1 \\bar \"|.\" }", {"width": nt_w})),
      spec_wide("score -- 6/8, sixteenths, a dotted pair", score("\\relative c'' { \\time 6/8 \\key d \\minor d8 e f g a bes | a16 g f e d cis d4. | bes'8. a16 g8 f4 e8 | d2. \\bar \"|.\" }", {"width": nt_w})),
      spec_wide("score -- bass clef, a tied chord, a bar's rest", score("\\relative c { \\clef bass \\time 3/4 c4 e g | <c, e g c>2. ~ | <c e g c>4 r r | R2. | g'8 a b c d e | f2 r4 \\bar \"||\" }", {"width": nt_w}))
    ]) })
  ])
end

def erp_month_end(state, lay)
  erp_card(
    "Month end",
    [badge("4 of 9 done", "warning")],
    [
      muted("The checklist below is the same document the handbook holds; the handbook is six hundred lines and is not read until it is opened."),
      row(
        {"gap": 2, "wrap": "wrap"},
        [
          {
            "k": "box",
            "s": {
              "display": "row",
              "justify": "center",
              "align": "center",
              "pad": [2, 4, 2, 4],
              "bg": "surface.raised",
              "border": 1,
              "border_color": "border.default",
              "radius": 2,
              "cursor": "pointer"
            },
            "p": {"id": "doc"},
            "on": {"click": "lazy_toggle"},
            "c": [text("Open the handbook", {"weight": "semibold", "size": 1})]
          },
          secondary_button("Email the pack", "ask_alert"),
          danger_button("Reopen the period…", "ask_confirm")
        ]
      ),
      (state["dialog_said"] ?? "") == "" ? muted("No answer yet.") : muted("You " + state["dialog_said"] + " it.")
    ]
  )
end

# The inline pickers. The same three the fields on the other sections open in
# a panel — same state, same handlers, drawn in the page instead of over it,
# which is what a scheduling screen wants and a form does not.
def erp_schedule_card(state, lay)
  cols = 1
  cols = 2 if lay["roomy"]
  cols = 3 if lay["wide"]
  pickers = [
    column(
      {"gap": 2, "width": "100%", "pad": [0, 4, 0, 4]},
      [
        text("Close date", {"weight": "bold"}),
        date_picker(state["cal_month"], state["cal_date"], "cal_pick", "cal_nav")
      ]
    ),
    column(
      {"gap": 2, "width": "100%", "pad": [0, 4, 0, 4]},
      [
        text("Stock count", {"weight": "bold"}),
        datetime_picker(
          state["dt_month"],
          state["dt_date"],
          state["dt_time"],
          state["dt_hour_open"] == true,
          state["dt_min_open"] == true,
          "dt_pick",
          "dt_nav",
          "dt_hour_toggle",
          "dt_min_toggle",
          "dt_hour",
          "dt_min"
        )
      ]
    ),
    column(
      {"gap": 2, "width": "100%", "pad": [0, 4, 0, 4]},
      [
        text("Reporting period", {"weight": "bold"}),
        date_range_picker(state["range_month"], state["range_start"], state["range_end"], "range_pick", "range_nav")
      ]
    )
  ]
  erp_card("Schedule", [], [{
    "k": "box",
    "s": {"display": "grid", "gap": 5, "width": "100%"},
    "p": {"columns": cols},
    "c": pickers
  }])
end

def erp_query_card(state)
  erp_card(
    "How the revenue figure is got",
    [muted("app/models/revenue.sl")],
    [
      code_block("soli jobs run close --period 2026-09    # what the nightly close calls"),
      gallery_code_viewer()
    ]
  )
end

# ---- Settings --------------------------------------------------------------

# The 3D scene (03 §1.2). Nothing here names a shader or a mesh: both props
# are optional, and with neither the client draws its own cube with its own
# module — so this section needs no asset endpoint and no WGSL in the repo,
# and it is the shortest honest demonstration of the kind.
#
# The radius on the node is the *quad's*, applied by the client when it
# composites the scene's target. The shader knows nothing about it, and that
# is the whole design: a scene inherits the corner, the opacity, the scissor
# of any scroller and the slide of any page transition from a quad it never
# sees.
def erp_scene_section(state, lay)
  playing = state["scene"] ?? false
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [
      erp_card(
        "A picture the client computed",
        [badge("needs the scene capability", "info")],
        [
          muted(
            "The server names a graphics program and a shape, both by content hash. " +
            "The client checks the program before it compiles it, renders it into a " +
            "target of its own, and draws that target as a single quad."
          ),
          # This one names no module, so it draws whatever the viewer allowed:
          # the grant is on somebody else's program, and the cube below is the
          # client's own. Said here because the distinction is the whole point
          # of the capability, and because nothing on this side could report it
          # anyway — 08 §8 is that the server is never told what was allowed.
          muted(
            "This one names no program of ours, so it draws the client's own cube and needs "
            + "no permission. A scene that names a shader does: without --allow scene the "
            + "client will not even fetch it, and the node draws its background instead. "
            + "Nothing here can tell which happened — the server is never told what a viewer allowed."
          ),
          row(
            {"gap": 5, "align": "center", "wrap": "wrap"},
            [
              scene(
                {"playing": playing, "uniforms": [0, 0, 0, 0, 0.36, 0.72, 0.95, 1]},
                {"width": 260, "height": 200, "radius": 4, "bg": "surface.sunken"}
              ),
              column(
                {"gap": 3},
                [
                  media_button(playing, "scene", {}),
                  muted(
                    playing
                      ? "Turning on the client's own clock. The tree is not sent again, and the server is not asked for a frame."
                      : "Still. It draws once and wakes nothing — which is what keeps a window with a scene in it at rest."
                  )
                ]
              )
            ]
          )
        ]
      )
    ]
  )
end

def erp_settings_section(state, lay)
  column(
    {"gap": lay["wide"] ? 5 : 3, "width": "100%"},
    [
      erp_company_card(state, lay),
      erp_preferences_card(state, lay),
      erp_typography_card(state, lay),
      gallery_editor(state),
      erp_diagnostics_card(state, lay)
    ]
  )
end

# Every one-line field the catalogue has, in the one place an application
# would put them: the form nobody fills in twice.
def erp_company_card(state, lay)
  left = [
    text_field("Legal name", state["co_name"], "co_name", {"required": true}),
    password_field("SMTP password", state["co_pass"], "co_pass", {
      "hint": "Never leaves this window. Show paints the text; Hide paints marks.",
      "on_reveal": "co_pass_reveal",
      "shown": state["co_pass_shown"] == true
    }),
    email_field("Billing address", state["co_email"], "co_email", {
      "required": true,
      "hint": "Where invoices are sent"
    }),
    number_field("VAT rate", state["co_vat"], "co_vat", {
      "min": 0,
      "max": 30,
      "step": 1,
      "on_step": "co_vat_step",
      "hint": "Per cent, 0 to 30"
    })
  ]
  right = [
    date_field(erp_dense(state).merge({
      "label": "Fiscal year starts",
      "value": state["co_start"],
      "month": state["co_start_month"],
      "open": state["co_start_open"] == true,
      "on_toggle": "co_start_toggle",
      "on_pick": "co_start_pick",
      "on_nav": "co_start_nav",
      "placeholder": "Pick a day"
    })),
    textarea_field("Invoice footer", state["co_footer"], "co_footer", {
      "rows": 4,
      "hint": "Printed under every total"
    })
  ]
  body = lay["wide"] ? row(
    {"gap": 5, "align": "start", "width": "100%"},
    [column({"gap": 4, "grow": 1, "basis": 280}, left), column({"gap": 4, "grow": 1, "basis": 280}, right)]
  ) : column({"gap": 4, "width": "100%"}, left.concat(right))
  erp_card(
    "Company",
    [muted("Meridian Industrial SAS")],
    [body, row({"gap": 2, "justify": "end", "width": "100%"}, [button("Save", "save")])]
  )
end

def erp_preferences_card(state, lay)
  left = column(
    {"gap": 3, "grow": 1, "basis": 260},
    [
      column(
        {"gap": 1},
        [
          muted("Currency"),
          radio_group(
            ["Euro", "Pound", "Dollar"],
            state["currency"],
            "currency_pick",
            {"name": "currency", "label": "Reporting currency"}
          )
        ]
      ),
      checkbox("Weekly digest", state["digest"] == true, "digest", {"id": "digest"}),
      switch("Email me on low stock", state["notify"] == true, "notify", {"id": "notify"})
    ]
  )
  # The caption is the server's, and one quantised step behind the thumb.
  #
  # It used to be the client's: it looked this key up *by name* -- the demo's
  # own atom, compiled into the client -- and rewrote the text locally while
  # the drag ran, because the drag was a round trip per mouse move and no
  # caption could keep up with one. The client owns the thumb now and speaks
  # only when the step changes, so the caption trails by one of those, which
  # is the lag every other value in this application has. The key stays
  # because it is a diff key: the text is patched, not rebuilt.
  right = column(
    {"gap": 2, "grow": 1, "basis": 260},
    [
      muted("Low stock threshold"),
      keyed("gallery_slider", slider(state["slider"], 0, 100, "slider", {"step": 5})),
      keyed("gallery_slider_value", muted("Value " + str(state["slider"])))
    ]
  )
  erp_card(
    "Preferences",
    [],
    [lay["wide"] ? row({"gap": 5, "align": "start", "width": "100%"}, [left, right]) : column({"gap": 4, "width": "100%"}, [left, right])]
  )
end

def erp_diagnostics_card(state, lay)
  erp_card(
    "Attachment formats",
    [muted("what the client decodes")],
    [
      muted("The same photograph, encoded three ways. The client tells them apart by their first bytes; the server only ever sends a hash."),
      gallery_pictures(lay["wide"])
    ]
  )
end

# The faces this application draws in, each shown in the one it names.
#
# Two of them the client carries and every EUI window has; the other two the
# server fetched from Google once and now serves from its own origin, named
# by the BLAKE3 of their bytes (`app/services/google_fonts.sl`,
# `config/routes.sl`). On the wire a font is one byte — a role — and the
# faces travel as assets like a picture does, so nothing here talks to a
# font service and nothing leaves the window (spec 02 §5.1, 08 §8).
#
# The weights are the second axis: one face per weight, and `"weight"`
# picks among the faces of a role. A family that came back with one weight
# only draws every row the same, which is the honest way to show that the
# download did not happen.
GALLERY_PANGRAM = "Sphinx of black quartz, judge my vow"

# The four names, resolved every render rather than remembered.
#
# `google_font_here` never touches the network — a `File.exists` and a
# re-declare that keeps the role the family already had — and it answers
# `"sans"` when the faces are not on disk, so a server that booted without
# a network draws this card in the faces it has instead of naming a font
# nothing declared. The download, and with it the manifest's protocol floor,
# belongs at boot: `config/routes.sl` calls the fetching form once.
def gallery_faces()
  ["sans", "mono", gallery_serif(), gallery_display()]
end

def gallery_serif()
  google_font_here("Playfair Display", [400, 700])
end

def gallery_display()
  google_font_here("Space Grotesk", [400, 700])
end

def erp_typography_card(state, lay)
  faces = gallery_faces()
  fetched = faces[2] != "sans" || faces[3] != "sans"
  erp_card(
    "Typefaces",
    [muted(fetched ? "two the client carries, two the server fetched" : "the two the client carries")],
    [
      muted("A style names a font by role. Sans and mono are the client's own; the others the server downloaded once and serves by hash, so the window opens no connection of its own."),
      column({"gap": 4, "width": "100%"}, faces.map(fn(face) { erp_typography_row(face, lay) }))
    ]
  )
end

def erp_typography_row(face, lay)
  column(
    {"gap": 1, "width": "100%"},
    [
      row(
        {"gap": 2, "align": "baseline"},
        [text(face, {"weight": "semibold", "size": 1}), muted(face == "sans" || face == "mono" ? "embedded" : "asset")]
      ),
      text(GALLERY_PANGRAM, {"font": face, "size": 4}),
      row(
        {"gap": 4, "wrap": "wrap"},
        ["regular", "medium", "semibold", "bold"].map(fn(w) {
          text(GALLERY_PANGRAM.substring(0, 12), {"font": face, "weight": w})
        })
      )
    ]
  )
end

# ---- The week, in four charts ----------------------------------------------
#
# A canvas is drawn at the size the server picked, so the width here has to
# be the one the layout will hand it: the content width (the window less the
# rail), less the page's padding, less the card's, less the gaps between the
# columns. The four series live in `erp_data.sl`.
def erp_charts(state, lay)
  cols = 1
  cols = 2 if lay["roomy"]
  cols = 3 if lay["wide"]
  cols = 4 if lay["rail"]
  gap = space_px(4, lay["density"])
  cw = int((erp_inner_px(lay) - (cols - 1) * gap) / cols)
  cw = 160 if cw < 160
  ch = 155
  series = erp_revenue()
  plots = [
    column(
      {"gap": 2},
      [text("Revenue", {"weight": "bold"}), chart_line("line", series["line"], cw, ch, erp_days(series["line"].length()))]
    ),
    column(
      {"gap": 2},
      [text("Cash", {"weight": "bold"}), chart_area("area", series["area"], cw, ch, erp_days(series["area"].length()))]
    ),
    column(
      {"gap": 2},
      [text("Orders", {"weight": "bold"}), chart_bar("bars", series["bars"], cw, ch, erp_days(series["bars"].length()))]
    ),
    column(
      {"gap": 2},
      [text("By channel", {"weight": "bold"}), chart_donut("mix", series["mix"], erp_mix_labels(), ch, ch)]
    )
  ]
  erp_card("This week", [muted("hover a chart")], [{
    "k": "box",
    "s": {"display": "grid", "gap": 4, "width": "100%"},
    "p": {"columns": cols},
    "c": plots
  }])
end

# ---- Three regions, three ways ---------------------------------------------
#
# The same eighteen numbers, drawn three times, because the form is an answer
# to a question and the three questions are different: which region is biggest
# this week (grouped), which way each region is going (lines), and how big the
# week was altogether (stack). Each carries a legend — past one series, colour
# stops being allowed to be the only thing that says which is which.
def erp_series_charts(state, lay)
  cols = 1
  cols = 2 if lay["roomy"]
  cols = 3 if lay["wide"]
  gap = space_px(4, lay["density"])
  cw = int((erp_inner_px(lay) - (cols - 1) * gap) / cols)
  cw = 200 if cw < 200
  ch = 165
  rows = erp_regions()
  names = erp_region_names()
  weeks = erp_weeks()
  plots = [
    column({"gap": 2}, [text("By region", {"weight": "bold"}), chart_grouped_bar("grp", rows, names, weeks, cw, ch)]),
    column(
      {"gap": 2},
      [text("Each region's run", {"weight": "bold"}), chart_multi_line("mline", rows, names, cw, ch, weeks)]
    ),
    column({"gap": 2}, [text("The week together", {"weight": "bold"}), chart_stacked_bar("stk", rows, names, weeks, cw, ch)])
  ]
  erp_card("Six weeks", [muted("hover a week")], [{
    "k": "box",
    "s": {"display": "grid", "gap": 4, "width": "100%"},
    "p": {"columns": cols},
    "c": plots
  }])
end

# ---- The charts that read down rather than across --------------------------
#
# Four forms whose categories are words: a name needs room to be read, so the
# rows run down and the marks run out to the right. The ranked bar spends one
# hue because its question is size; the variance spends two because its
# question is sign; the heatmap is boxes rather than a canvas, so a cell
# hit-tests itself; and the dumbbell draws the distance rather than the two
# ends, because the distance is the reading.
def erp_ranked_charts(state, lay)
  cols = lay["wide"] ? 2 : 1
  gap = space_px(4, lay["density"])
  cw = int((erp_inner_px(lay) - (cols - 1) * gap) / cols)
  cw = 260 if cw < 260
  plots = [
    column({"gap": 2}, [text("Top parts", {"weight": "bold"}), chart_ranked_bar("rank", erp_top_products(), cw, 168)]),
    column(
      {"gap": 2},
      [text("Against target", {"weight": "bold"}), chart_diverging_bar("var", erp_variance(), cw, 150)]
    ),
    column(
      {"gap": 2},
      [text("When the orders land", {"weight": "bold"}), chart_heatmap("load", erp_load(), erp_load_cols(), erp_load_rows(), cw, 120)]
    ),
    column(
      {"gap": 2},
      [text("Lead time, before and after", {"weight": "bold"}), chart_dumbbell("lead", erp_lead_times(), cw, 132)]
    )
  ]
  erp_card("Where the work is", [muted("hover a row")], [{
    "k": "box",
    "s": {"display": "grid", "gap": 4, "width": "100%"},
    "p": {"columns": cols},
    "c": plots
  }])
end

# ---- The board -------------------------------------------------------------
#
# Three columns of cards a hand can move, and the whole of what the server does
# about it is reorder a list of ids. The client resolves the gesture — the
# slop, the grip, the half-second hold on a phone, the slot under the pointer,
# the list scrolling when the hand reaches its edge — and says three things:
# grabbed, over here now, put down (06 §6).
#
# The preview is the move itself. On each `drag_over` the card is put where the
# hand says, the view renders from the new order, and the diff turns the
# permutation into one `MoveChild` — four bytes. There is no ghost to draw and
# no insertion line to invent, because the board *is* the preview.

ERP_BOARD_COLUMNS = ["Backlog", "In progress", "Done"]

def erp_board_cards
  {
    "t1": {"title": "Reconcile October stock", "who": "Camille", "tone": "accent"},
    "t2": {"title": "Chase SO-24003", "who": "Tom", "tone": "warning"},
    "t3": {"title": "Price list for Q4", "who": "Iris", "tone": "info"},
    "t4": {"title": "Close the Lyon count", "who": "Grace", "tone": "success"},
    "t5": {"title": "Archive 2025 invoices", "who": "Nightly", "tone": "accent"},
    "t6": {"title": "Rewrite the pick sheet", "who": "Camille", "tone": "info"}
  }
end

def erp_board_defaults
  {"Backlog": ["t1", "t2", "t3"], "In progress": ["t4", "t5"], "Done": ["t6"]}
end

# The board's share of the component's state. `gallery_defaults` builds from
# these rather than from whatever arrives, so a key that is not named here is
# dropped on every round trip — which is a good rule and an easy one to be
# caught by.
def erp_board_state_defaults
  {"kan": erp_board_defaults(), "kan_held": "", "kan_from": ["Backlog", 0], "kan_say": " "}
end

# One card. Keyed, because the key is what the client holds it by across a
# move between columns — the node itself is destroyed and rebuilt there, and
# its id with it (02 §5).
def erp_board_card(id, card, held)
  body = column(
    {"gap": 1, "grow": 1},
    [text(card["title"], {"weight": "semibold", "size": 1}), muted(card["who"])]
  )
  style = {
    "display": "row",
    "gap": 2,
    "align": "center",
    "pad": 3,
    "radius": 2,
    "bg": "surface.raised",
    "border": 1,
    "border_color": held ? "accent.base" : "border.subtle",
    "shadow": held ? 2 : 0,
    "opacity": held ? 160 : 255,
    "width": "100%",
    "transition": "fast"
  }
  # The card says which card it is in its props, never in the event's name
  # (03 §4), and hears the grab so the server knows what is in the hand.
  # The draggable node is the stack, not the row inside it. A column resolves
  # the slot by looking at which of its own children can be picked up (06
  # §6.2), so wrapping the card in something that could not was enough to make
  # every drop land at the top.
  built = draggable(id, "card", style.merge({"display": "stack"}), [{"k": "box", "s": {"display": "row", "gap": 2, "align": "center", "width": "100%"}, "c": [drag_grip("Move " + card["title"]), body]}, erp_board_ghost(id, card, held)], {
    "p": {"card": id, "label": card["title"]},
    # The grab reveals this card's own ghost rather than waiting for the
    # answer: a chunk cannot read the pointer, but it does not need to — it
    # reveals, and the client places (04 §5).
    "on": {
      "drag_start": {
        "local": "gh_" + id + ".style = @up",
        "styles": {"up": erp_board_ghost_style(true)},
        "then": "kan_grab"
      }
    }
  })
  built
end

def erp_board_column(state, name, ids, cards)
  held = state["kan_held"] ?? ""
  rows = ids.map(fn(id) { erp_board_card(id, cards[id], id == held) })
  rows = [muted("nothing here")] if rows.length() == 0
  drop_zone(
    "card",
    {"display": "column", "gap": 2, "pad": 2, "radius": 3, "bg": "surface.sunken", "width": "100%", "min_height": 120},
    "kan_over",
    "kan_drop",
    [row({"gap": 2, "align": "center", "pad": [0, 1, 1, 1]}, [text(name, {"weight": "bold", "size": 1}), spacer(), muted(str(ids.length()))])].concat(rows),
    {"column": name}
  )
end

# What a screen reader is told. The client does not announce — announcing is
# prose and prose is content — so the move says itself here, in a node the
# platform reads out when its text changes (03 §6.1).
def erp_board_say(state)
  keyed("kan_say", {
    "k": "text",
    "t": state["kan_say"] ?? " ",
    "s": {"size": 0, "fg": "text.muted"},
    "p": {"role": "status", "live": "polite"}
  })
end

# What the hand carries. The card itself travels — the server answers each
# `drag_over` by making the move, so the board is its own preview (06 §6.3) —
# and this is the label that comes along for the ride, so the eye has something
# attached to the pointer while the columns rearrange under it.
#
# `position: pointer` is the whole of it: an absolute `overlay` in a `stack`,
# which the client keeps under the hand without laying anything out again
# (04 §5). Hidden is `display: none` rather than a transparency, because the
# top layer is hit-tested first and asks nothing about opacity — a ghost left
# in the layout would answer every `drag_over` meant for the column beneath.
def erp_board_ghost_style(shown)
  shown ? {
    "display": "row",
    "width": 240,
    "bg": "surface.raised",
    "fg": "text.default",
    "border": 1,
    "border_color": "accent.base",
    "radius": 2,
    "shadow": 2,
    "pad": 3,
    # Translucent, because it is a picture of the card and not the card: the
    # column it is passing over goes on being readable underneath it, and the
    # eye is told which of the two is the real one.
    "opacity": 190,
    "position": "pointer",
    "margin": [2, 0, 0, 0],
    "z": 6
  } : {"display": "none", "position": "pointer"}
end

# One a card, and hidden, because a chunk can only set text and a style — it
# cannot build a card. The whole block is therefore drawn ahead of time and the
# grab does nothing but reveal the right one, which is what makes it appear in
# the same frame the hand moves rather than one round trip later. A hidden
# overlay is `display: none`: no rect, no layout, nothing hit-tested.
def erp_board_ghost(id, card, held)
  {
    "k": "overlay",
    "key": "gh_" + id,
    "s": erp_board_ghost_style(held),
    "c": [row(
      {"gap": 2, "align": "center", "width": "100%"},
      [
        {"k": "icon", "s": {"width": 18, "height": 18, "fg": "text.muted"}, "p": {"name": "grip"}},
        column({"gap": 1, "grow": 1}, [text(card["title"], {"weight": "semibold", "size": 1}), muted(card["who"])])
      ]
    )]
  }
end

def erp_board(state, lay)
  board = state["kan"] ?? erp_board_defaults()
  cards = erp_board_cards()
  cols = ERP_BOARD_COLUMNS.map(fn(name) { erp_board_column(state, name, board[name] ?? [], cards) })
  grid = {
    "k": "box",
    "s": {"display": lay["roomy"] ? "grid" : "column", "gap": 3, "width": "100%", "align": "start"},
    "p": {"columns": 3},
    "c": cols
  }
  erp_card(
    "The week's work",
    [muted("drag a card by its grip, or focus one and press Space")],
    [grid, erp_board_say(state)]
  )
end

# The server's whole share of a drag. `drag_start` latches what is in the hand
# and where it came from; `drag_over` puts it where the hand says, which *is*
# the preview; `drop` either lets it stand or, on the sentinel slot, puts it
# back where it began.
def erp_board_event(state, event, params, props)
  board = state["kan"] ?? erp_board_defaults()
  cards = erp_board_cards()
  return state unless event == "kan_over" || event == "kan_drop" || event == "kan_grab"

  if event == "kan_grab"
    was = board_at(board, props["card"] ?? "")
    held = set_key(set_key(state, "kan_held", props["card"] ?? ""), "kan_from", was)
    return set_key(held, "kan", board)
  end

  id = state["kan_held"] ?? ""
  return state if id == ""

  # The slot counts the container's **draggable** children and nothing else
  # (06 §6.2), so the header above the cards is already discounted and a card's
  # slot is its place among the cards. Taking the chrome off again here was a
  # second correction for a fault that was really in the client — the cards had
  # been wrapped in something that could not be picked up — and it left every
  # drop a place too high once that was fixed.
  slot = drag_slot(params)
  col = props["column"] ?? board_at(board, id)[0]
  if event == "kan_over"
    # No slot yet — the gesture has begun but the client has not said where.
    # `board_move` reads a negative slot as 0, so moving here would throw the
    # card to the top of the column on every grab. Leave the board alone until
    # the hand says something.
    return state if slot < 0
    return set_key(state, "kan", board_move(board, id, col, slot))
  end

  # The drop. A cancelled gesture carries `-1` and the card goes home.
  if slot < 0
    was = state["kan_from"] ?? board_at(board, id)
    put = board_move(board, id, was[0], was[1])
    return set_key(set_key(set_key(state, "kan", put), "kan_held", ""), "kan_say", cards[id]["title"] + " stayed in " + was[0])
  end
  put = board_move(board, id, col, slot)
  said = cards[id]["title"] + " moved to " + col + ", " + str(slot + 1) + " of " + str(put[col].length())
  set_key(set_key(set_key(state, "kan", put), "kan_held", ""), "kan_say", said)
end

# ---- The two charts with an axis of their own ------------------------------
#
# A candlestick and a Gantt, which the four above are not: one scales to the
# extent of its lows and highs rather than to a top, and one runs its bands
# across the rows rather than down the columns. Both are canvases the server
# sizes, so both ask `erp_inner_px` what the card will actually give them.
def erp_plan_charts(state, lay)
  cols = lay["wide"] ? 2 : 1
  gap = space_px(4, lay["density"])
  cw = int((erp_inner_px(lay) - (cols - 1) * gap) / cols)
  cw = 240 if cw < 240
  ch = 183
  plots = [
    column(
      {"gap": 2},
      [text("Meridian, 9 sessions", {"weight": "bold"}), chart_candle("candles", erp_sessions(), cw, ch)]
    ),
    column({"gap": 2}, [text("Rollout 24.3", {"weight": "bold"}), chart_gantt("plan", erp_plan(), cw, ch)])
  ]
  erp_card("The quarter", [muted("hover a session or a task")], [{
    "k": "box",
    "s": {"display": "grid", "gap": 4, "width": "100%"},
    "p": {"columns": cols},
    "c": plots
  }])
end

# ---- What the handler answers ----------------------------------------------

# The date fields all answer the same three events, so one function answers
# them for every field: a new picker costs a line in the view and nothing
# here. `name` is the state key holding the value; `name + "_open"` and
# `name + "_month"` are the two beside it.
ERP_PICKERS = ["nf_date", "nf_slot", "inv_date", "co_start"]

def erp_picker_name(event)
  found = ""
  i = 0
  while i < ERP_PICKERS.length()
    name = ERP_PICKERS[i]
    found = name if event == name + "_toggle" || event == name + "_pick" || event == name + "_nav"
    i = i + 1
  end
  found
end

def erp_picker(state, name, event, props)
  return set_key(state, name + "_open", !(state[name + "_open"] ?? false)) if event == name + "_toggle"
  return set_key(state, name + "_month", month_shift(state[name + "_month"], props["delta"])) if event == name + "_nav"

  # A picked day closes the panel. A range does not — it has a second end to
  # collect — which is why `range_pick` is not one of these.
  set_key(set_key(state, name, props["date"]), name + "_open", false)
end

# A field's `change` carries the whole value, once, when the field is left.
def erp_field(state, key, params)
  set_key(state, key, params["payload"])
end

def erp_step(state, key, props, o)
  set_key(state, key, number_stepped(state[key], props["delta"], o))
end

# How many tags a purchase order may carry. A cap is the one thing `tag_add`
# cannot decide for itself, and a field with no ceiling wraps to six lines.
ERP_TAG_MAX = 12

# Every event the tag field sends, in one function, in `erp_picker`'s shape.
#
# Six of the seven are a line each. Keeping them together is what makes the
# seventh readable, because the rules worth knowing are relations between
# them: a new draft is a new panel, so it voids the highlight; the panel is
# open whenever the field has the caret; and `take_focus` is true for exactly
# one batch, the one answering the click that took the caret away.
#
# The seventh is `inv_tag_pick`, and it is what it is because of the order the
# client sends things in. A press on a suggestion moves focus off the field
# before the click lands (03 §3), so the server hears `blur` — and a blur that
# commits has already made a tag out of "urg" by the time "Urgent" arrives.
# The blur records that it committed and the pick takes that tag back: the
# word in the panel is the one that was meant, and the fragment was only how
# it was found. `tag_add` appends, so "the one the blur made" is the last one.
def erp_tag_event(state, name, params, props)
  ety_tags = state["inv_tags"] ?? []
  ety_draft = state["inv_tag_draft"] ?? ""
  ety_words = tag_suggest(ERP_TAGS, ety_tags, ety_draft, TAG_SUGGEST_MAX)
  ety_at = state["inv_tag_at"] ?? -1
  ety_said = state["inv_tag_said"] == true
  # True while this batch asked for the caret back, which is to say: the
  # `focus` that arrives next is the one we asked for and not one the person
  # gave. `inv_tag_focus` already says exactly that and nothing else, so it
  # is read here rather than a second flag being invented for it.
  ety_asked = state["inv_tag_focus"] == true
  # Both are true for one event and then stop being true, so every path clears
  # them and the two that want them set them again below.
  state = set_key(set_key(state, "inv_tag_focus", false), "inv_tag_said", false)

  if name == "inv_tag_draft"
    state = set_key(state, "inv_tag_draft", params["payload"])
    return set_key(set_key(state, "inv_tag_at", -1), "inv_tag_open", true)
  end

  if name == "inv_tag_commit"
    ety_word = ety_draft
    ety_word = ety_words[ety_at] if ety_at >= 0 && ety_at < ety_words.length()
    state = set_key(state, "inv_tags", tag_add(ety_tags, ety_word, {"max": ERP_TAG_MAX}))
    state = set_key(state, "inv_tag_draft", "")
    return set_key(set_key(state, "inv_tag_at", -1), "inv_tag_open", true)
  end

  if name == "inv_tag_key"
    ety_key = (params["payload"] ?? [""])[0]
    # 03 §3.1 tier 3: `Backspace` only reaches a server when the press moved
    # nothing in the text, so there is no guard here — the client already made
    # the one that matters.
    return set_key(state, "inv_tags", tag_remove(ety_tags, ety_tags.length() - 1)) if ety_key == "Backspace"
    return set_key(set_key(state, "inv_tag_open", false), "inv_tag_at", -1) if ety_key == "Escape"
    return set_key(set_key(state, "inv_tag_at", tag_highlight(ety_words.length(), ety_at, 1)), "inv_tag_open", true) if ety_key == "ArrowDown"
    return set_key(set_key(state, "inv_tag_at", tag_highlight(ety_words.length(), ety_at, -1)), "inv_tag_open", true) if ety_key == "ArrowUp"

    return state
  end

  return set_key(state, "inv_tags", tag_remove(ety_tags, tag_at(props["id"]))) if name == "inv_tag_drop"

  if name == "inv_tag_pick"
    ety_tags = tag_remove(ety_tags, ety_tags.length() - 1) if ety_said
    state = set_key(state, "inv_tags", tag_add(ety_tags, props["id"], {"max": ERP_TAG_MAX}))
    state = set_key(state, "inv_tag_draft", "")
    state = set_key(state, "inv_tag_at", -1)
    # The panel shuts. A word picked out of it is a choice made, and a panel
    # still standing there afterwards — showing every other familiar word,
    # because the draft it was narrowing is gone — is the widget asking a
    # question nobody asked it. The caret comes back so the next tag can be
    # typed, and typing is what opens the panel again.
    return set_key(set_key(state, "inv_tag_focus", true), "inv_tag_open", false)
  end

  # A focus this handler asked for is not a person arriving at the field, so
  # it does not reopen what the pick just shut.
  if name == "inv_tag_focus"
    return state if ety_asked

    return set_key(state, "inv_tag_open", true)
  end

  if name == "inv_tag_blur"
    ety_grown = tag_add(ety_tags, ety_draft, {"max": ERP_TAG_MAX})
    state = set_key(state, "inv_tags", ety_grown)
    state = set_key(state, "inv_tag_said", ety_grown.length() > ety_tags.length())
    state = set_key(state, "inv_tag_draft", "")
    return set_key(set_key(state, "inv_tag_at", -1), "inv_tag_open", false)
  end

  state
end

def erp_say(state, message)
  set_key(set_key(state, "toast", message), "toast_tone", "success")
end

# The clock of a datetime field: two selects, so the value cannot be
# anything but HH:MM, and picking either closes both.
def erp_set_time(state, name, which, value)
  bits = (state[name + "_time"] ?? "00:00").split(":")
  h = bits[0]
  m = "00"
  m = bits[1] if bits.length() > 1
  h = value if which == "hour"
  m = value if which == "min"
  state[name + "_time"] = h + ":" + m
  state[name + "_hour_open"] = false
  state[name + "_min_open"] = false
  state
end

# Dropping one chip clears one filter, and the chip carries which.
def erp_drop_filter(state, key)
  return set_key(set_key(state, "range_start", ""), "range_end", "") if key == "range"
  return set_key(state, key, false) if key == "unpaid" || key == "group"
  return set_key(state, "select_value", "Any status") if key == "select_value"

  set_key(state, key, "")
end

def erp_clear_filters(state)
  state = set_key(state, "select_value", "Any status")
  state = set_key(state, "unpaid", false)
  state = set_key(state, "group", false)
  state = set_key(state, "search", "")
  state = set_key(state, "range_start", "")
  state = set_key(state, "range_end", "")
  set_key(state, "page", 1)
end

# ---- The state -------------------------------------------------------------
#
# Composed per section rather than as one long literal, because a key that is
# not declared here is dropped on the next round trip — including, for an
# editor, on every keystroke — and a list of eighty in one place is a list
# nobody checks against the section that owns them.

# What a back means here (06 §1.3). The order is the order a person went in.
#
# The customer is only *inside* anything on a narrow Customers page: that is
# the one place this application stacks rather than switching between
# siblings. Wide, the list and the detail are two halves of one split and
# there is nothing to come back out of — and a back from Orders that quietly
# deselected a customer nobody was looking at would be a back that did
# nothing anyone could see.
def erp_back(state)
  lay = erp_layout(state)
  deep = (state["section"] ?? "Dashboard") == "Customers" && !lay["wide"] && (state["cust_sel"] ?? "") != ""
  return set_key(state, "cust_sel", "") if deep
  return set_key(state, "section", "Dashboard") if (state["section"] ?? "Dashboard") != "Dashboard"

  state
end

def erp_chrome_defaults
  {
    "section": "Dashboard",
    # Which page transition the sections change with (03 §5). `none` by
    # default: a cut is what this application did before there was a choice,
    # and a demonstration should start from what everyone already has.
    "page_motion": "none",
    "page_motion_open": false,
    "nav_open": false,
    "acct_open": false,
    "search": "",
    "palette": false,
    "palette_query": "",
    "palette_at": -1,
    "demo_pass": "hunter2",
    "demo_pass_shown": false,
    "demo_otp": "",
    "demo_otp_focus": false,
    "demo_otp_gen": 0,
    "demo_wh": "Lyon dock",
    "demo_wh_open": false,
    "demo_wh_query": "",
    "demo_wh_at": -1,
    "demo_ctx": false,
    "demo_split": false,
    "demo_marks": ["Late"],
    "demo_rating": 4,
    "demo_confirm": false,
    "demo_low": 2000,
    "demo_high": 8000,
    "demo_amount": "1500",
    "demo_rows": [],
    "demo_tree": ["asm"],
    "demo_filter": {"op": "and", "items": [{"field": "Status", "cmp": "is", "value": "Late"}]},
    "demo_filter_open": "",
    # One row ticked on arrival, so the bulk bar is on screen: a widget that
    # only exists after you have found out how to make it appear is a widget
    # a catalogue has not shown you.
    "demo_sel": {"ids": ["r1"], "all": false, "scope": "demo"},
    "demo_views": [],
    "demo_view": "",
    "demo_view_dirty": false,
    "cat_check": true,
    "cat_switch": false,
    "cat_radio": "Standard",
    "cat_tab": "Overview",
    "cat_md": erp_cat_md_doc(),
    "cat_open": "a",
    "cat_page": 2,
    "cat_text": "Meridian SA",
    "cat_num": "12",
    "cat_note": "",
    "cat_tags": ["urgent"],
    "cat_tag_draft": "",
    "cat_menu": false,
    "cat_pane": 500,
    "cat_pane_drag": false,
    "cat_select": "Any status",
    "cat_select_open": false,
    "cat_charts": [],
    "cat_score": [],
    "cat_drawer": false,
    "cat_pick_sel": {"ids": [], "all": false, "scope": "cat"},
    "shortcuts": false,
    "seg": "Week",
    "sheet": false,
    "toast": "",
    "toast_tone": "success",
    "dialog": "",
    "dialog_said": "",
    "shown": [],
    "doc_window": [0, 24],
    "devbar": true,
    "sound": false,
    # The meters' own state, and it has to be declared here or it does not
    # exist. `gallery_defaults` copies `state` onto this table and returns
    # *this table*, so a key that is not in it is dropped on every pass —
    # the `level` event arrived, the handler stored the reading, and the
    # next render threw it away. From outside that is a debug bar full of
    # `sound_level` events and a meter that never lights a cell.
    "vu": [0, 0],
    "vu_peak": [-1, -1],
    "video": false,
    "scene": false,
    "video_at": 0,
    "video_seek": 0,
    "viewport": {
      "width": 1280,
      "height": 800,
      "scale": 1.0,
      "mode": "light",
      "density": "cozy",
      "font_scale": 1.0
    }
  }
end

def erp_orders_defaults
  {
    "page": 1,
    "select_open": false,
    "select_value": "Any status",
    "combo_query": "",
    "combo_at": -1,
    "sort_by": "Due date",
    "unpaid": false,
    "group": false,
    "order_sel": "",
    "order_menu": false,
    "order_ctx": false,
    "range_month": "2026-09",
    "range_start": "",
    "range_end": "",
    "range_open": false,
    "nf_open": false,
    "nf_tried": false,
    "nf_ref": "",
    "nf_customer": "",
    "nf_email": "",
    "nf_qty": "20",
    "nf_notes": "",
    "nf_date": "",
    "nf_date_open": false,
    "nf_date_month": "2026-09",
    "nf_slot": "2026-09-18",
    "nf_slot_time": "09:30",
    "nf_slot_open": false,
    "nf_slot_month": "2026-09",
    "nf_slot_hour_open": false,
    "nf_slot_min_open": false,
    "grid_rows": gallery_invoices(),
    "grid_row": "",
    "grid_col": "",
    "grid_edit": false,
    "grid_sort": "",
    "grid_dir": "asc",
    "grid_menu": false
  }
end

def erp_customers_defaults
  {
    "cust_sel": "C-101",
    "cust_tab": "Profile",
    "cust_notes": "",
    "open": "a",
    "tree_open": ["C-101"],
    "split_x": 380,
    "split_x_drag": false,
    "split_y": 500,
    "split_y_drag": false
  }
end

def erp_inventory_defaults
  {
    "inv_sku": "",
    "inv_qty": "100",
    "inv_wh": "Lyon",
    "inv_wh_open": false,
    "inv_date": "",
    "inv_date_open": false,
    "inv_date_month": "2026-09",
    "inv_window": [0, 24],
    "short_sel": {"ids": [], "all": false, "scope": "short"},
    "stock_sel": {"ids": [], "all": false, "scope": "stock"},
    "inv_whs": {"ids": [], "all": false, "scope": "whs"},
    "inv_whs_open": false,
    "inv_tags": ["Urgent"],
    "inv_tag_draft": "",
    "inv_tag_open": false,
    # Where the arrows are in the panel. Not a selection: nothing is chosen
    # until Enter or a click, and -1 means Enter commits what was typed.
    "inv_tag_at": -1,
    # One batch's worth of "put the caret back", set by a click that stole it.
    "inv_tag_focus": false,
    # Whether the last blur turned the draft into a tag. See `erp_tag_event`.
    "inv_tag_said": false
  }
end

def erp_reports_defaults
  {
    "cal_month": "2026-09",
    "cal_date": "",
    "dt_month": "2026-09",
    "dt_date": "2026-09-06",
    "dt_time": "09:30",
    "dt_hour_open": false,
    "dt_min_open": false
  }
end

def erp_settings_defaults
  {
    "co_name": "Meridian Industrial SAS",
    "co_email": "billing@meridian.test",
    "co_pass": "hunter2",
    "co_pass_shown": false,
    "co_vat": "20",
    "co_footer": "Meridian Industrial SAS · 14 rue des Docks, Lyon · VAT FR-88-402-113",
    "co_start": "2026-01-01",
    "co_start_open": false,
    "co_start_month": "2026-01",
    "currency": "Euro",
    "digest": true,
    "notify": false,
    "slider": 40,
    # The editor's buffer. Seeded on the first look rather than here, so the
    # sample is split once a session and not once an event.
    "ed": {}
  }
end

def gallery_defaults(state)
  base = erp_chrome_defaults()
    .merge(erp_orders_defaults())
    .merge(erp_customers_defaults())
    .merge(erp_inventory_defaults())
    .merge(erp_reports_defaults())
    .merge(erp_settings_defaults())
    .merge(erp_files_defaults())
    .merge(erp_board_state_defaults())
    .merge(erp_live_defaults())
    .merge({"cp": {}})
  for key in base.keys()
    base[key] = state[key] unless state[key].nil?
  end
  base
end

def gallery(event_data)
  event = event_data["event"]
  params = event_data["params"]
  props = params["props"] ?? {}
  state = gallery_defaults(event_data["state"] ?? {})
  picker = erp_picker_name(event)
  return erp_picker(state, picker, event, props) unless picker == ""

  return erp_board_event(state, event, params, props) if event == "kan_grab" || event == "kan_over" || event == "kan_drop"

  # `file_upload` is the server's own event and names no node, so two
  # pickers on one page are told apart by the transfer id the `file_pick`
  # carried — this line, before whatever else claims the event.
  return erp_cat_md_step(state, "upload", params) if event == "file_upload" && md_edit_wants?(erp_cat_md(state), params)

  # Seventeen gestures, one line: the editor names its own handlers from the
  # prefix and takes them apart again, so nothing here has to list them.
  return erp_cat_md_step(state, md_edit_what("cat_md", event), params) if md_edit_mine?("cat_md", event)

  return erp_files_event(state, event, params, props) if erp_files_owns?(event)

  # The Campaigns section is `campaigns_controller.sl`'s table, whose events
  # all start `cp_` so they cannot be mistaken for this page's own `search`,
  # `page` or `sort`.
  return gallery_campaigns(state, event, params) if event.starts_with?("cp_")

  match event {
    # The shell.
    "nav" => set_key(set_key(state, "section", props["path"]), "nav_open", false),
    # Back is not a button here, it is the platform's: the section goes back
    # to the one it opens on, and a person on a phone gets out of the
    # application from there rather than being held in it.
    # Back pops the deepest thing there is: out of a customer first, then out
    # of the section, and then nothing — at which point the window lets the
    # platform have the gesture, which on a phone is how you leave.
    "nav_back" => erp_back(state),
    "nav_toggle" => set_key(state, "nav_open", !(state["nav_open"] ?? false)),
    "acct_toggle" => set_key(state, "acct_open", !(state["acct_open"] ?? false)),
    "acct_pick" => erp_say(set_key(state, "acct_open", false), props["item"] + " — not in a demonstration"),
    "sign_out" => erp_say(set_key(state, "acct_open", false), "Signed out. Not really: there is nothing to sign out of."),
    "search" => set_key(erp_field(state, "search", params), "page", 1),
    "seg" => set_key(state, "seg", props["option"]),
    "page_motion_toggle" => set_key(state, "page_motion_open", !(state["page_motion_open"] ?? false)),
    "page_motion_pick" => set_key(set_key(state, "page_motion", props["value"] ?? "none"), "page_motion_open", false),
    "sheet" => set_key(state, "sheet", !state["sheet"]),
    "toast_done" => set_key(state, "toast", ""),
    # The dashboard.
    "forecast_toggle" => set_key(state, "shown", toggle_id(state["shown"] ?? [], "forecast")),
    "sound" => gallery_sound_toggle(state),
    "sound_level" => gallery_sound_level(state, params),
    "scene" => set_key(state, "scene", !(state["scene"] ?? false)),
    # The live card. A tick is the whole of it: the window the chart draws is
    # a pure function of this number (`erp_floor_window`), so the handler
    # neither keeps a history nor trims one.
    "live_tick" => set_key(state, "live_t", (state["live_t"] ?? 0) + 1),
    "live_play" => set_key(state, "live_on", !(state["live_on"] ?? true)),
    "live_rate" => erp_live_rate(state, props["option"]),
    "video" => set_key(
      set_key(state, "video", !(state["video"] ?? false)),
      "video_at",
      state["video"] ?? false ? state["video_at"] : 0
    ),
    "video_time" => set_key(state, "video_at", params["payload"][0]),
    "video_done" => set_key(set_key(state, "video", false), "video_at", 1440),
    "video_scrub" => set_key(
      set_key(state, "video_seek", int(params["payload"][0] * 1440 / 200)),
      "video_at",
      int(params["payload"][0] * 1440 / 200)
    ),
    "sound_ended" => set_key(state, "sound", false),
    # Orders: the filter bar owns one key each, so the chips can be built
    # from the state alone and dropping one is a single assignment.
    "select_toggle" => set_key(set_key(set_key(state, "select_open", !(state["select_open"] ?? false)), "combo_query", ""), "combo_at", -1),
    "select_close" => set_key(set_key(state, "select_open", false), "combo_query", ""),
    "combo_change" => set_key(set_key(state, "combo_query", params["payload"].to_s), "combo_at", -1),
    "combo_key" => erp_combo_key(state, params),
    "combo_submit" => erp_combo_submit(state),
    "select_pick" => set_key(set_key(set_key(set_key(state, "select_value", props["value"]), "select_open", false), "combo_query", ""), "page", 1),
    "sort_pick" => set_key(state, "sort_by", props["value"]),
    "unpaid" => set_key(set_key(state, "unpaid", !(state["unpaid"] ?? false)), "page", 1),
    "group" => set_key(state, "group", !(state["group"] ?? false)),
    "chip_drop" => set_key(erp_drop_filter(state, props["key"]), "page", 1),
    "clear_filters" => erp_clear_filters(state),
    "page" => set_key(state, "page", props["page"]),
    "order_pick" => set_key(set_key(set_key(state, "order_sel", props["ref"]), "order_menu", false), "order_ctx", false),
    "order_ctx" => set_key(set_key(state, "order_sel", props["ref"]), "order_ctx", true),
    "order_ctx_close" => set_key(state, "order_ctx", false),
    "row_menu" => set_key(state, "order_menu", !(state["order_menu"] ?? false)),
    "row_action" => erp_say(set_key(set_key(state, "order_menu", false), "order_ctx", false), props["item"] + " " + (state["order_sel"] ?? "")),
    "export" => erp_say(state, "Sixty-three orders exported"),
    "range_toggle" => set_key(state, "range_open", !(state["range_open"] ?? false)),
    "range_nav" => set_key(state, "range_month", month_shift(state["range_month"], props["delta"])),
    "range_pick" => set_key(pick_range(state, props["date"]), "page", 1),
    # The new order.
    "order_new" => set_key(set_key(state, "nf_open", true), "nf_tried", false),
    "order_close" => set_key(state, "nf_open", false),
    "order_create" => erp_create_order(state),
    "nf_ref" => erp_field(state, "nf_ref", params),
    "nf_customer" => erp_field(state, "nf_customer", params),
    "nf_email" => erp_field(state, "nf_email", params),
    "nf_qty" => erp_field(state, "nf_qty", params),
    "nf_qty_step" => erp_step(state, "nf_qty", props, {"min": 1, "max": 999, "step": 5}),
    "nf_notes" => erp_field(state, "nf_notes", params),
    "nf_slot_hour_toggle" => set_key(
      set_key(state, "nf_slot_hour_open", !(state["nf_slot_hour_open"] ?? false)),
      "nf_slot_min_open",
      false
    ),
    "nf_slot_min_toggle" => set_key(
      set_key(state, "nf_slot_min_open", !(state["nf_slot_min_open"] ?? false)),
      "nf_slot_hour_open",
      false
    ),
    "nf_slot_hour" => erp_set_time(state, "nf_slot", "hour", props["value"]),
    "nf_slot_min" => erp_set_time(state, "nf_slot", "min", props["value"]),
    # Customers.
    "cust_pick" => set_key(state, "cust_sel", props["id"]),
    "cust_tab" => set_key(state, "cust_tab", props["tab"]),
    "cust_notes" => erp_field(state, "cust_notes", params),
    "toggle" => set_key(state, "open", props["id"] == state["open"] ? "" : props["id"]),
    "tree" => set_key(state, "tree_open", toggle_id(state["tree_open"], props["id"])),
    "split_x" => split_event(state, params, "split_x", "row", gallery_split_extent(state), 220, 260, 6),
    "split_y" => split_event(state, params, "split_y", "column", 260, 70, 70, 6),
    # Inventory.
    "inv_sku" => erp_field(state, "inv_sku", params),
    "inv_qty" => erp_field(state, "inv_qty", params),
    "inv_qty_step" => erp_step(state, "inv_qty", props, {"min": 0, "max": 999, "step": 25}),
    "inv_wh_toggle" => set_key(state, "inv_wh_open", !(state["inv_wh_open"] ?? false)),
    "inv_wh_pick" => set_key(set_key(state, "inv_wh", props["value"]), "inv_wh_open", false),
    "inv_send" => erp_say(state, "Purchase order sent to " + (state["inv_wh"] ?? "")),
    "inv_window" => set_key(state, "inv_window", params["payload"]),
    "short_toggle" => gallery_short_toggle(state, props["id"]),
    "short_all" => gallery_short_all(state),
    "short_clear" => set_key(state, "short_sel", selection_none(state["short_sel"])),
    "short_reorder" => gallery_short_reorder(state),
    "stock_toggle" => gallery_stock_toggle(state, props["id"]),
    "stock_all" => gallery_stock_all(state),
    "stock_clear" => set_key(state, "stock_sel", selection_none(state["stock_sel"])),
    "stock_order" => gallery_stock_order(state),
    "whs_toggle" => set_key(state, "inv_whs_open", !(state["inv_whs_open"] ?? false)),
    "whs_pick" => gallery_whs_pick(state, props["id"]),
    "inv_tag_draft" => erp_tag_event(state, "inv_tag_draft", params, props),
    "inv_tag_commit" => erp_tag_event(state, "inv_tag_commit", params, props),
    "inv_tag_key" => erp_tag_event(state, "inv_tag_key", params, props),
    "inv_tag_drop" => erp_tag_event(state, "inv_tag_drop", params, props),
    "inv_tag_pick" => erp_tag_event(state, "inv_tag_pick", params, props),
    "inv_tag_focus" => erp_tag_event(state, "inv_tag_focus", params, props),
    "inv_tag_blur" => erp_tag_event(state, "inv_tag_blur", params, props),
    # Reports: the inline pickers, and the handbook.
    "cal_nav" => set_key(state, "cal_month", month_shift(state["cal_month"], props["delta"])),
    "cal_pick" => set_key(state, "cal_date", props["date"]),
    "dt_nav" => set_key(state, "dt_month", month_shift(state["dt_month"], props["delta"])),
    "dt_pick" => set_key(state, "dt_date", props["date"]),
    "dt_hour_toggle" => set_key(
      set_key(state, "dt_hour_open", !(state["dt_hour_open"] ?? false)),
      "dt_min_open",
      false
    ),
    "dt_min_toggle" => set_key(set_key(state, "dt_min_open", !(state["dt_min_open"] ?? false)), "dt_hour_open", false),
    "dt_hour" => erp_set_time(state, "dt", "hour", props["value"]),
    "dt_min" => erp_set_time(state, "dt", "min", props["value"]),
    "lazy_toggle" => set_key(state, "shown", toggle_id(state["shown"] ?? [], props["id"])),
    "lazy_close" => set_key(state, "shown", (state["shown"] ?? []).filter(fn(x) { x != props["id"] })),
    "doc_window" => set_key(state, "doc_window", params["payload"]),
    # Settings.
    "co_name" => erp_field(state, "co_name", params),
    "co_pass" => erp_field(state, "co_pass", params),
    "co_pass_reveal" => set_key(state, "co_pass_shown", !(state["co_pass_shown"] ?? false)),
    "co_email" => erp_field(state, "co_email", params),
    "palette_toggle" => set_key(set_key(set_key(state, "palette", !(state["palette"] ?? false)), "palette_query", ""), "palette_at", -1),
    "palette_change" => set_key(set_key(state, "palette_query", params["payload"].to_s), "palette_at", -1),
    "palette_key" => erp_palette_key(state, params),
    "palette_submit" => erp_palette_submit(state),
    "palette_pick" => erp_palette_pick(state, (props["id"] ?? "").to_s),
    "palette_close" => set_key(set_key(state, "palette", false), "palette_query", ""),
    "demo_pass" => erp_field(state, "demo_pass", params),
    "demo_pass_reveal" => set_key(state, "demo_pass_shown", !(state["demo_pass_shown"] ?? false)),
    "demo_otp" => erp_demo_otp(state, params, props),
    "demo_wh_toggle" => set_key(set_key(set_key(state, "demo_wh_open", !(state["demo_wh_open"] ?? false)), "demo_wh_query", ""), "demo_wh_at", -1),
    "demo_wh_change" => set_key(set_key(state, "demo_wh_query", params["payload"].to_s), "demo_wh_at", -1),
    "demo_wh_pick" => set_key(set_key(set_key(state, "demo_wh", props["value"]), "demo_wh_open", false), "demo_wh_query", ""),
    "demo_wh_key" => erp_demo_wh_key(state, params),
    "demo_wh_submit" => erp_demo_wh_submit(state),
    "demo_ctx" => set_key(state, "demo_ctx", true),
    "demo_ctx_close" => set_key(state, "demo_ctx", false),
    "demo_ctx_pick" => erp_say(set_key(state, "demo_ctx", false), (props["item"] ?? "").to_s + " PO-1042"),
    "demo_split_toggle" => set_key(state, "demo_split", !(state["demo_split"] ?? false)),
    "demo_split_pick" => erp_say(set_key(state, "demo_split", false), (props["item"] ?? "").to_s),
    "demo_save" => erp_say(state, "Saved"),
    "demo_mark" => erp_demo_mark(state, props),
    "demo_rate" => set_key(state, "demo_rating", props["value"] ?? 0),
    "demo_confirm_open" => set_key(state, "demo_confirm", true),
    "demo_confirm_no" => set_key(state, "demo_confirm", false),
    "demo_confirm_yes" => erp_say(set_key(state, "demo_confirm", false), "Archived PO-1042"),
    "demo_range" => erp_demo_range(state, params, props),
    "demo_amount" => erp_field(state, "demo_amount", params),
    "demo_row" => erp_demo_row(state, props),
    "demo_tree" => erp_demo_tree(state, props),
    "shortcuts_open" => set_key(state, "shortcuts", true),
    "shortcuts_close" => set_key(state, "shortcuts", false),
    "fb_op" => set_key(state, "demo_filter", filter_edit(state["demo_filter"], (props["path"] ?? "").to_s, fn(g) { g.merge({"op": props["option"]}) })),
    "fb_add" => set_key(state, "demo_filter", filter_edit(state["demo_filter"], (props["path"] ?? "").to_s, fn(g) { g.merge({"items": (g["items"] ?? []).concat([filter_blank(ERP_FILTER_FIELDS, ERP_FILTER_CMPS)])}) })),
    "fb_group" => set_key(state, "demo_filter", filter_edit(state["demo_filter"], (props["path"] ?? "").to_s, fn(g) { g.merge({"items": (g["items"] ?? []).concat([filter_group_blank(ERP_FILTER_FIELDS, ERP_FILTER_CMPS)])}) })),
    "fb_remove" => set_key(state, "demo_filter", filter_drop(state["demo_filter"], (props["path"] ?? "").to_s)),
    "fb_open" => set_key(state, "demo_filter_open", erp_demo_filter_slot(state, props)),
    "fb_field" => erp_demo_filter_set(state, props, "field", props["value"]),
    "fb_cmp" => erp_demo_filter_set(state, props, "cmp", props["value"]),
    "fb_value" => erp_demo_filter_set(state, props, "value", params["payload"].to_s),
    "demo_row_pick" => set_key(state, "demo_sel", selection_toggle(erp_demo_sel(state), (props["id"] ?? "").to_s)),
    "demo_row_all" => set_key(state, "demo_sel", selection_all(erp_demo_sel(state))),
    "demo_row_clear" => set_key(state, "demo_sel", selection([], "demo")),
    "demo_bulk" => erp_demo_bulk(state, props),
    "demo_view_pick" => erp_demo_view_pick(state, props),
    "demo_view_save" => erp_demo_view_save(state),
    "demo_view_drop" => erp_demo_view_drop(state, props),
    "cat_check" => set_key(state, "cat_check", !(state["cat_check"] ?? false)),
    "cat_switch" => set_key(state, "cat_switch", !(state["cat_switch"] ?? false)),
    "cat_radio" => set_key(state, "cat_radio", props["option"] ?? props["value"] ?? ""),
    "cat_tab" => set_key(state, "cat_tab", props["tab"] ?? ""),
    "cat_open" => set_key(state, "cat_open", (state["cat_open"] ?? "") == (props["id"] ?? "").to_s ? "" : (props["id"] ?? "").to_s),
    "cat_page" => set_key(state, "cat_page", props["page"] ?? 1),
    "cat_text" => erp_field(state, "cat_text", params),
    "cat_num" => erp_field(state, "cat_num", params),
    "cat_note" => erp_field(state, "cat_note", params),
    "cat_menu" => set_key(state, "cat_menu", !(state["cat_menu"] ?? false)),
    "cat_pane" => split_event(state, params, "cat_pane", "row", lay_extent_for_cat(state), 120, 120, 6),
    "cat_select_toggle" => set_key(state, "cat_select_open", !(state["cat_select_open"] ?? false)),
    "cat_pick" => set_key(state, "cat_pick_sel", selection_toggle(erp_cat_pick(state), (props["id"] ?? "").to_s)),
    "cat_select_pick" => set_key(set_key(state, "cat_select", props["value"]), "cat_select_open", false),
    "cat_charts" => set_key(state, "cat_charts", (state["cat_charts"] ?? []).includes?("on") ? [] : ["on"]),
    "cat_score" => set_key(state, "cat_score", (state["cat_score"] ?? []).includes?("on") ? [] : ["on"]),
    "cat_drawer" => set_key(state, "cat_drawer", !(state["cat_drawer"] ?? false)),
    "cat_menu_pick" => erp_say(set_key(state, "cat_menu", false), (props["item"] ?? "").to_s),
    "cat_say" => erp_say(state, (props["said"] ?? "Done").to_s),
    "co_vat" => erp_field(state, "co_vat", params),
    "co_vat_step" => erp_step(state, "co_vat", props, {"min": 0, "max": 30, "step": 1}),
    "co_footer" => erp_field(state, "co_footer", params),
    "currency_pick" => set_key(state, "currency", props["value"]),
    "digest" => set_key(state, "digest", !(state["digest"] ?? false)),
    "notify" => set_key(state, "notify", !(state["notify"] ?? false)),
    "slider" => set_slider(state, params),
    "save" => erp_say(state, "Company details saved"),
    # The grid, the editor, the dialogs and the dev bar.
    "grid_select" => gallery_grid_select(state, params),
    "grid_change" => gallery_grid_change(state, params),
    "grid_sort" => gallery_grid_sort(state, props["col"]),
    "grid_key" => gallery_grid_key(state, params),
    "ed_key" => set_key(state, "ed", ed_key(gallery_editor_state(state), params["payload"][0], params["payload"][1])),
    "ed_click" => set_key(state, "ed", ed_click(gallery_editor_state(state), params)),
    "ed_reload" => set_key(state, "ed", gallery_editor_reset(state)),
    "ask_alert" => set_key(state, "dialog", "alert"),
    "ask_confirm" => set_key(state, "dialog", "confirm"),
    "dialog_ok" => set_key(set_key(state, "dialog", ""), "dialog_said", "confirmed"),
    "dialog_cancel" => set_key(set_key(state, "dialog", ""), "dialog_said", "cancelled"),
    "dialog_close" => set_key(set_key(state, "dialog", ""), "dialog_said", "acknowledged"),
    "dev_bar_toggle" => set_key(state, "devbar", false),
    "connect" => set_key(state, "viewport", params["viewport"] ?? state["viewport"]),
    "viewport" => set_key(state, "viewport", params["viewport"] ?? state["viewport"]),
    _ => state,
  }
end

# ---- The page --------------------------------------------------------------
#
# One scroller holds the section that is up; everything above it — the rail,
# the top bar — is outside, so the page moves under a header that stays. The
# layers over it are in the order they have to be looked at: the drawer and
# the sheet, then the new order, then a question, then the handbook, then
# what the last click did, and last the dev bar.
# The table keeps its state under "cp" and says what it did through the
# gallery's toast rather than its own, so one page has one place for news.
def gallery_campaigns(gc_state, gc_event, gc_params)
  gc_cp = cp_reduce(gc_state["cp"] ?? {}, gc_event, gc_params)
  gc_said = gc_cp["toast"] ?? ""
  gc_cp["toast"] = ""
  gc_state = set_key(gc_state, "cp", gc_cp)
  return gc_state if gc_said == ""

  erp_say(gc_state, gc_said)
end

def gallery_view(raw_state)
  state = gallery_defaults(raw_state ?? {})
  lay = erp_layout(state)
  section = state["section"] ?? "Dashboard"
  body = erp_dashboard(state, lay)
  body = erp_live_section(state, lay) if section == "Live"
  body = erp_orders_section(state, lay) if section == "Orders"
  body = erp_customers_section(state, lay) if section == "Customers"
  body = erp_inventory_section(state, lay) if section == "Inventory"
  body = erp_scene_section(state, lay) if section == "Scene"
  body = erp_files_section(state, lay) if section == "Files"
  body = erp_reports_section(state, lay) if section == "Reports"
  # The page's padding is 20 px a side when wide and 12 when not (`pad` 6 / 4
  # below), and the card is told the width that leaves.
  body = campaigns_card(state["cp"], erp_content_px(lay) - (lay["wide"] ? 40 : 24)) if section == "Campaigns"
  body = erp_settings_section(state, lay) if section == "Settings"
  body = erp_catalogue_section(state, lay) if section == "Catalogue"
  # One keyed page per section. The key is the section's name, so switching
  # sections removes a child and inserts another — which is what a client
  # renders as one leaving and one arriving (03 §5). `scale` is the
  # fade-through: the sections are siblings, neither is deeper than the other,
  # and a slide would claim a direction that does not exist between them.
  # The `bg` on the wrapper is what makes a transition readable. A page with
  # no background of its own is a sheet of glass: while one is leaving and the
  # next arriving they occupy the same rectangle, so both sets of text are on
  # screen at once, overlapping and half-lit. That reads as a rendering fault
  # rather than as motion. `surface.base` is exactly what the client clears
  # the surface to (`Role::SurfaceBase`, eui-render/src/paint.rs), so an
  # opaque page is indistinguishable from its own background when nothing is
  # moving, and hides the other page completely when something is.
  #
  # On a wrapper and not on the scroller's column: that column is as tall as
  # its content, so a short section would paint only part of the rectangle
  # and let the outgoing page show through under it.
  body_page = nav_page(
    section,
    column(
      # `grow` and not `height: 100%`. The two look interchangeable and are
      # not: this sits in a column that also holds the top bar, so 100% is
      # the whole column — bar included — and the page ends up taller than
      # the room left for it by exactly the bar's height. Its bottom falls
      # below the window, where no scroll offset reaches, and the last card
      # of every section becomes unreachable. `grow` takes what is left.
      {"grow": 1, "width": "100%", "min_height": 0, "bg": "surface.base"},
      [scroll({"grow": 1, "min_height": 0}, [column({"gap": lay["wide"] ? 5 : 3, "pad": lay["wide"] ? 6 : 4, "width": "100%"}, [body])])]
    ),
    {"motion": state["page_motion"] ?? "none"}
  )
  layers = [erp_shell(state, lay, body_page)]
  layers = layers.concat([drawer(
    [
      h2("Meridian"),
      restyle(sidebar(ERP_SECTIONS, section, "nav", ERP_SECTION_ICONS), {"width": "100%", "bg": "none", "border": 0, "pad": 0}),
      spacer(),
      erp_profile(state),
      button("Close", "nav_toggle")
    ],
    {"label": "Sections", "on_close": "nav_toggle"}
  )]) if state["nav_open"] == true && !lay["rail"]
  layers = layers.concat([erp_queue_sheet(state)]) if state["sheet"] == true
  layers = layers.concat([erp_new_order(state)]) if state["nf_open"] == true
  asking = state["dialog"] ?? ""
  layers = layers.concat([confirm(
    "Reopen September?",
    "The period is closed and its invoices are numbered. Nothing here is real, so nothing is lost.",
    "dialog_ok",
    "dialog_cancel",
    {"ok": "Reopen", "danger": true}
  )]) if asking == "confirm"
  # The handbook is neither read nor parsed while it is closed: `lazy` does
  # not call the thunk, so the page behind pays nothing for it.
  layers = layers.concat([lazy(
    "doc",
    state["shown"],
    {"k": "box", "s": {"display": "none"}},
    fn() { gallery_doc(state) }
  )])
  layers = layers.concat([alert(
    "Sent",
    "The pack is on its way to the four people who ask for it every month.",
    "dialog_close",
    {"ok": "Good"}
  )]) if asking == "alert"
  layers = layers.concat([command_palette(
    state["palette_query"] ?? "",
    erp_commands(),
    state["palette_at"] ?? -1,
    {
      "on_change": "palette_change",
      "on_key": "palette_key",
      "on_pick": "palette_pick",
      "on_submit": "palette_submit",
      "on_close": "palette_close",
      "key": "erp_cmd"
    }
  )]) if state["palette"] == true
  layers = layers.concat([shortcut_sheet(ERP_SHORTCUTS, "shortcuts_close")]) if state["shortcuts"] == true
  layers = layers.concat([drawer(
    [h2("A drawer"), muted("A sheet from the left edge. Escape closes it, and so does the scrim."), spacer(), button("Close", "cat_drawer")],
    {"label": "Drawer", "on_close": "cat_drawer", "key": "cat_drawer"}
  )]) if state["cat_drawer"] == true
  layers = layers.concat([erp_toast(state)]) unless (state["toast"] ?? "") == ""
  layers = layers.concat([dev_bar(eui_stats(), state["devbar"] ?? true)])
  root = stack({"gap": 0}, layers)
  # 06 §1.3: back belongs to the root or to nobody, so this is the only place
  # it can be asked for. With it, Android's own back button, `Alt+Left`, the
  # mouse's fourth button and a swipe from the leading edge all arrive here as
  # the same event — and without it they go on meaning what they meant to the
  # platform, which on a phone is "leave the application".
  root["on"] = {"back": "nav_back"}
  root
end

# What the last action did, in the top corner, until it is clicked away. A
# toast that dismissed itself would need a clock the server does not have.
#
# The overlay is as tall as the toast and no taller. An overlay given the
# window's height is a sheet of glass over the whole page: it is in the top
# layer, so every click lands on *it* and the application underneath stops
# answering. The dev bar has always been placed this way; this follows it.
# Creating asks the fields the same questions they ask themselves. Nothing
# stops a client sending `order_create` with an empty form — the sheet's
# buttons are a courtesy, not a gate — so the handler decides, and a form
# that does not pass comes back with `nf_tried` set and says why.
def erp_create_order(state)
  ok = (state["nf_ref"] ?? "").strip() != ""
  ok = false if (state["nf_customer"] ?? "").strip() == ""
  ok = false unless email_valid?(state["nf_email"])
  return set_key(state, "nf_tried", true) unless ok

  erp_say(
    set_key(set_key(state, "nf_open", false), "nf_tried", false),
    "Order raised for " + (state["nf_customer"] ?? "")
  )
end

def erp_toast(state)
  note = toast(state["toast"], state["toast_tone"] ?? "success")
  # It goes on its own. `wake` is 06 §1.1: the node asks to be woken in so
  # many milliseconds and the client obliges, which is the only clock in
  # this protocol — the server has none, and a toast that waited for a
  # click would still be sitting there tomorrow. Clicking it is the
  # shortcut, not the mechanism.
  note["p"] = (note["p"] ?? {}).merge({"wake": 3200})
  note["on"] = {"click": "toast_done", "wake": "toast_done"}
  note["s"]["cursor"] = "pointer"
  {
    "k": "overlay",
    "s": {
      "position": "absolute",
      "align": "start",
      "justify": "end",
      "pad": 6,
      "width": "100%"
    },
    "c": [note]
  }
end

# The queue the banner opens: what is late, and nothing else.
def erp_queue_sheet(state)
  widths = [110, 150, 110]
  late = erp_orders(63).filter(fn(order) { order["status"] == "Late" })
  rows = range(0, late.length() > 6 ? 6 : late.length()).map(fn(i) {
    table_row("late-" + late[i]["ref"], [late[i]["ref"], late[i]["customer"], late[i]["amount"]], widths)
  })
  sheet(
    "right",
    [
      h2("Past due"),
      text("Nine orders are past their promised date.", {"fg": "text.muted"}),
      table_header(["Order", "Customer", "Amount"], widths)
    ].concat(rows).concat([button("Close", "sheet")]),
    {"label": "Past due", "on_close": "sheet"}
  )
end

# ---------------------------------------------------------------- feed
# A social feed of thousands of fixed-height cards in a virtualised list —
# the performance check: the client lays out and paints only what it shows,
# and a like is one round trip that patches one card.

FEED_NAMES = [
  "Ada",
  "Grace",
  "Linus",
  "Margaret",
  "Dennis",
  "Barbara",
  "Ken",
  "Radia",
  "Bjarne",
  "Frances",
  "Guido",
  "Hedy",
  "Alan",
  "Sophie",
  "Tim",
  "Anita",
  "Yukihiro",
  "Leslie",
  "Rob",
  "Katherine"
]
FEED_TEXTS = [
  "Shipped the virtualised list today: ten thousand rows, one layout pass, nothing off screen touched.",
  "A protocol without a document engine is a client that does less. That is the whole idea.",
  "Hot take: the byte budget is the design review. If the frame is bigger, the design got worse.",
  "Rewrote the layout engine's shrink step. CSS had it right about min-size: auto. Who knew.",
  "Every widget in the catalogue is a plain function returning a hash. No classes, no native code.",
  "Dark mode with zero bytes on the wire: the roles resolve on the client, the server never learns.",
  "The counter's click is 25 bytes. The answer is 9. I keep checking, it keeps being true.",
  "Fonts embedded, no system enumeration, no fingerprint. Privacy is a testable claim now.",
  "Charts drawn by the same rounded-rectangle shader as everything else. A segment is a capsule.",
  "Keyboard focus walks document order and wraps. Enter and Space are clicks. Escape drops it.",
  "Signed manifest, pinned on first use, rotation only with the old key's blessing.",
  "One artefact, no browser: the server on a thread, the window on the main one, a cookie between them.",
  "Measured, not promised: 96 MB. The runtime is the weight, not the window.",
  "The gallery opened on glass for the first time and found two bugs in ten minutes. Screens are tests.",
  "A wheel notch is 100 px eased over 180 ms, and a Magic Mouse sends zeros in between. Now known."
]
FEED_TONES = ["accent.base", "info.base", "success.base", "warning.base", "danger.base"]

# How many posts a real timeline asks X for. The endpoint takes 5 to 100;
# fifty is two screens of scrolling and a fifth of a Basic day's quota.
FEED_LIVE = 50

# A card's media, decided by its number alone so the row heights cost an
# arithmetic each and no card has to be built to know them.
def feed_media(i)
  return "video" if i % 11 == 0
  return "audio" if i % 7 == 0
  return "image" if i % 3 == 0

  ""
end

def feed_post(i)
  name = FEED_NAMES[(i * 7) % FEED_NAMES.length()]
  {
    "id": i,
    "name": name,
    "handle": "@" + name.downcase() + str(i % 97),
    "initial": name[0],
    "tone": FEED_TONES[(i * 13) % FEED_TONES.length()],
    "when": str(1 + (i * 31) % 23) + (i % 2 == 0 ? "h" : "m"),
    "text": FEED_TEXTS[(i * 11) % FEED_TEXTS.length()],
    "replies": (i * 17) % 41,
    "reposts": (i * 29) % 113,
    "likes": (i * 43) % 977,
    "n": i + 1,
    "media": feed_media(i),
    "image": feed_media(i) == "image" ? "public/images/feed/" + str((i * 7) % 8) + ".png" : nil
  }
end

# Four heights: text only, a sound, a picture, a moving picture.
def feed_height_of(media)
  return 316 if media == "image"
  return 356 if media == "video"
  return 184 if media == "audio"

  128
end

def feed_card_height(post)
  feed_height_of(post["media"])
end

# The feed is windowed (spec 04 §7.1): the client says which rows are in
# view, the server builds those cards and no other. Forty thousand posts
# cost the client forty thousand row heights and the server one window.
def feed(event_data)
  event = event_data["event"]
  params = event_data["params"]
  state = event_data["state"] ?? {}
  liked = state["liked"] ?? []
  posts = state["posts"] ?? []
  trouble = state["trouble"] ?? ""
  source = state["source"] ?? "x.com"
  # A real timeline is fetched when the window opens and when it is asked
  # for, never on a scroll: X allows five reads a quarter of an hour, and
  # a scroll can ask for a hundred windows in that time. What comes back
  # says why when it is empty, so a feed that quietly shows the sample is
  # never a mystery.
  if x_linked() && (event == "connect" || event == "refresh")
    answer = x_timeline(FEED_LIVE)
    posts = answer["posts"]
    trouble = answer["error"]
    source = answer["source"] ?? "x.com"
  end
  count = posts.length() > 0 ? posts.length() : (state["count"] ?? 10)
  window = state["window"] ?? [0, 0]
  sound = state["sound"] ?? -1
  moving = state["moving"] ?? -1
  at = state["at"] ?? 0
  duration = state["duration"] ?? 0
  seek = state["seek"] ?? 0
  keep = {
    "liked": liked,
    "posts": posts,
    "trouble": trouble,
    "source": source,
    "count": count,
    "window": window,
    "sound": sound,
    "moving": moving,
    "at": at,
    "duration": duration,
    "seek": seek
  }
  match event {
    "like" => keep.merge({"liked": toggle_id(liked, params["props"]["id"])}),
    "more" => keep.merge({"count": posts.length() > 0 ? count : count + 5000}),
    "window" => keep.merge({"window": params["payload"]}),
    "play" => keep.merge({"sound": sound == params["props"]["id"] ? -1 : params["props"]["id"]}),
    "sound_ended" => keep.merge({"sound": -1}),
    "video_play" => keep.merge({
      "moving": moving == params["props"]["id"] ? -1 : params["props"]["id"],
      "at": 0,
      "seek": 0
    }),
    "video_time" => keep.merge({
      "at": params["payload"][0],
      "duration": params["payload"][1]
    }),
    "video_ended" => keep.merge({
      "moving": -1,
      "at": duration
    }),
    "video_seek" => video_seek(keep, params),
    _ => keep,
  }
end
# A picture plays only when asked, and only one at a time.

# The height of row `i`, without building the post: what the client needs
# for every row, so the scroll extent and the row tops are exact.
def feed_height(i)
  feed_height_of(feed_media(i))
end

FEED_HEIGHTS = {}

def feed_heights(count)
  cached = FEED_HEIGHTS[count]
  return cached unless cached.nil?

  heights = range(0, count).map(fn(i) { feed_height(i) })
  FEED_HEIGHTS[count] = heights
  heights
end

# Cards are pure functions of (id, liked): built once, kept while they are
# near the window. The view is still a function of state; this only spares
# the interpreter the work of rebuilding identical hashes on every event.
FEED_CARDS = {}

# A click on the bar: its x over its width, times the length. The bar
# says how wide it is, so the two never disagree.
def video_seek(keep, params)
  width = params["props"]["w"] ?? 300
  duration = keep["duration"] ?? 0
  ms = duration > 0 ? int(params["payload"][0] * duration / width) : 0
  keep.merge({"seek": ms, "at": ms})
end

# A card from a post X sent, rather than one invented from its number.
def feed_live_card(i, post, liked, play)
  built = keyed(i, post_card(post, liked, play, feed_card_height(post)))
  built["p"] = {"row": i}
  built
end

def feed_build(i, liked, play)
  post = feed_post(i)
  built = keyed(i, post_card(post, liked, play, feed_card_height(post)))
  built["p"] = {"row": i}
  built
end

# A card that is playing something changes four times a second; caching
# it would fill the cache with one entry per position. The others are
# pure functions of (id, liked) and are kept.
def feed_card(i, liked, play)
  return feed_build(i, liked, play) if (play["sound"] ?? false) || (play["video"] ?? false)

  key = str(i) + (liked ? ":liked" : "")
  cached = FEED_CARDS[key]
  return cached unless cached.nil?

  built = feed_build(i, liked, play)
  FEED_CARDS[key] = built
  built
end

# Cards far from the window are let go: the cache holds a few windows,
# not the feed.
def feed_prune(first, last)
  return if FEED_CARDS.size() < 400

  keep = {}
  for key in FEED_CARDS.keys()
    i = int(key.split(":")[0])
    keep[key] = FEED_CARDS[key] if i >= first - 100 && i <= last + 100
  end
  FEED_CARDS = keep
end

def feed_view(state)
  liked = state["liked"] ?? []
  posts = state["posts"] ?? []
  live = posts.length() > 0
  count = live ? posts.length() : (state["count"] ?? 10)
  window = state["window"] ?? [0, 0]
  # The client asks for the rows in view plus two viewports either side, and
  # only once the scroll has been still (04 §7.1). Answering with more than
  # it asked for is runway that costs nothing to hold: a fling that outruns
  # its own request lands on cards instead of the sunken placeholder. A few
  # dozen extra cards is the order §7.1 already budgets for.
  runway = 30
  first = window[0] - runway
  first = 0 if first < 0
  last = window[1] + runway
  last = count - 1 if last > count - 1
  feed_prune(first, last)
  sound = state["sound"] ?? -1
  moving = state["moving"] ?? -1
  at = state["at"] ?? 0
  duration = state["duration"] ?? 0
  seek = state["seek"] ?? 0
  cards = last < first ? [] : range(first, last + 1).map(fn(i) {
    play = {
      "sound": i == sound,
      "video": i == moving,
      "at": i == moving ? at : 0,
      "duration": i == moving ? duration : 0,
      "seek": i == moving ? seek : 0
    }
    # Fifty real cards are cheap to build and change under the account;
    # forty thousand invented ones are what the cache is for.
    live ? feed_live_card(i, posts[i], liked.includes?(i), play) : feed_card(i, liked.includes?(i), play)
  })
  heights = live ? posts.map(fn(post) { feed_card_height(post) }) : feed_heights(count)
  # An account is linked, so a Refresh is what the header offers; the
  # sample instead offers more of itself.
  trouble = state["trouble"] ?? ""
  linked = live || trouble != ""
  tail = linked ? loading_button("Refresh", "refresh", "refresh") : loading_button("Load 5 000 more", "more", "more")
  # What the header says is what the feed is: an account's timeline, the
  # reason there is none, or the sample that needs no account at all.
  label = live ? str(count) + " posts from " + (state["source"] ?? "x.com") : str(count) + " posts"
  label = trouble if trouble != ""
  tone = live ? "success" : "info"
  tone = "danger" if trouble != ""
  header = row(
    {
      "gap": 3,
      "align": "center",
      "pad": [3, 4, 3, 4],
      "bg": "surface.raised",
      "border": [0, 0, 1, 0],
      "border_color": "border.subtle"
    },
    [h1("Feed"), badge(label, tone), spacer(), tail]
  )
  column(
    {
      "gap": 0,
      "align": "center",
      "bg": "surface.base"
    },
    [column(
      {
        "gap": 0,
        "width": "100%",
        "max_width": 680,
        "grow": 1,
        "bg": "surface.raised"
      },
      [header, list_window({"grow": 1}, 128, count, heights, cards, "window")]
    )]
  )
end
