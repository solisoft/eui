# The live reference. Only explicit examples can run. Query values are never
# evaluated as code or used as file paths, and no demo writes application data.
def showcase(data)
  p = data["params"] ?? {}
  s = data["state"] ?? {}
  ev = data["event"]
  if ev == "connect"
    key = (p["example"] ?? "button").to_s
    defaults = {
      "tabs": "Overview",
      "segmented": "Week",
      "radio_group": "Net 30",
      "select": "EUR",
      "navbar": "Home",
      "sidebar": "Inbox",
      "accordion": "about"
    }
    return {
      "example": key,
      "choice": defaults[key].to_s,
      "n": 0,
      "on": key == "switch",
      "chosen": key == "tag_field" || key == "multi_select" ? ["Design"] : [],
      "month": "2026-09",
      "day": "2026-09-08",
      "time": "09:30"
    }
  end
  props = p["props"] ?? {}
  selected = props["value"] ?? props["option"] ?? props["item"] ?? props["id"] ?? props["label"] ?? props["tab"].to_s
  said = p["payload"]
  return split_event(s, p, "split", "row", 360, 80, 80, 6) if ev == "split"
  if md_edit_mine?("md", ev)
    return s.merge({"doc": markdown_editor_step(s["doc"] ?? erp_cat_md_doc(), md_edit_what("md", ev), p)})
  end

  if s["example"] == "command_palette" && [
    "save",
    "pick",
    "key"
  ].includes?(ev)
    hits = command_match(showcase_commands(), s["value"].to_s)
    i = s["at"] ?? 0
    if ev == "key"
      key = (said ?? [""])[0]
      return s.merge({"closed": true}) if key == "Escape"
      if key == "ArrowDown"
        return s.merge({"at": tag_highlight(hits.length(), i, 1)})
      end

      if key == "ArrowUp"
        return s.merge({"at": tag_highlight(hits.length(), i, -1)})
      end

      return s unless key == "Enter"
    end
    return s if hits.length() == 0
    return s.merge({"closed": true, "notice": ev == "pick" ? selected : hits[i.clamp(0, hits.length() - 1)]["label"]})
  end
  if ev == "sort"
    prev = s["sort"] ?? {}
    col = props["col"]
    dir = prev["col"] == col && prev["dir"] == "asc" ? "desc" : "asc"
    rows = grid_sort_rows(s["grid_rows"] ?? showcase_rows(), col, dir)
    return s.merge({
      "sort": {"col": col, "dir": dir},
      "grid_rows": rows,
      "editing": {}
    })
  end
  if ev == "cell"
    cell = {"col": props["col"], "row": props["row"]}
    edit = p["kind"] == "click" && (s["cell"] ?? {})["row"] == cell["row"] && (s["cell"] ?? {})["col"] == cell["col"]
    return s.merge({"cell": cell, "editing": edit ? cell : {}})
  end
  return gallery_grid_change(s.merge({"grid_rows": s["grid_rows"] ?? showcase_rows()}), p) if ev == "write"

  match ev {
    "viewport" => s,
    "window" => s.merge({"window": said}),
    "toggle" => s.merge({"on": !s["on"]}),
    "stop" => s.merge({"on": false}),
    "close" => s.merge({"closed": !(s["closed"] ?? false)}),
    "edit" => s.merge({"value": said.to_s, "at": 0}),
    "pick" => s.merge({
      "choice": selected,
      "on": false,
      "notice": selected.to_s,
      "n": s["n"] + 1
    }),
    "add" => s.merge({"chosen": tag_add(s["chosen"], s["value"].to_s), "value": ""}),
    "remove" => s.merge({"chosen": s["chosen"].filter(fn(x) { x != selected })}),
    "mark" => s.merge({"chosen": selection_toggle({"ids": s["chosen"]}, selected)["ids"]}),
    "step" => s.merge({"n": (s["n"] + (props["delta"] ?? 1)).clamp(0, 998)}),
    "set_stars" => s.merge({"stars": selected}),
    "level" => s.merge({"level": said}),
    "range" => s.merge({"lo": said[0], "hi": said[1]}),
    "page" => s.merge({"page": props["page"] ?? 1}),
    "month" => s.merge({"month": month_shift(s["month"], props["delta"] ?? 1)}),
    "date" => s.merge({"day": props["date"], "on": false}),
    "time" => s.merge({"time": said.to_s}),
    "hour" => s.merge({"hour": !(s["hour"] ?? false)}),
    "minute" => s.merge({"minute": !(s["minute"] ?? false)}),
    "hour_pick" => s.merge({
      "time": selected.to_s + ":" + s["time"].split(":")[1],
      "hour": false
    }),
    "minute_pick" => s.merge({
      "time": s["time"].split(":")[0] + ":" + selected.to_s,
      "minute": false
    }),
    "otp" => s.merge({"value": otp_take(s["value"].to_s, said.to_s, {"digits": 6})}),
    _ => s.merge({
      "notice": "Action received",
      "n": (s["n"] ?? 0) + 1
    }),
  }
end

def showcase_rows
  [{
    "id": "a",
    "label": "Ada",
    "amount": "€ 420"
  }, {
    "id": "b",
    "label": "Marie",
    "amount": "€ 270"
  }]
end

def showcase_commands
  ["Open project", "Save draft", "New workspace"]
end

def showcase_sample(state)
  w = 360
  n = state["n"] ?? 0
  on = state["on"] == true
  value = state["value"].to_s
  choice = state["choice"].to_s
  chosen = state["chosen"] ?? []
  level = state["level"] ?? 64
  month = state["month"] ?? "2026-09"
  day = state["day"] ?? "2026-09-08"
  time = state["time"] ?? "09:30"
  picker = {
    "key": "date",
    "label": "Delivery",
    "month": month,
    "value": day,
    "start": day,
    "finish": "2026-09-20",
    "time": time,
    "open": on,
    "on_toggle": "toggle",
    "on_pick": "date",
    "on_nav": "month",
    "on_hour_toggle": "hour",
    "on_min_toggle": "minute",
    "on_hour": "hour_pick",
    "on_min": "minute_pick"
  }
  commands = showcase_commands()
  a = [3, 7, 4, 9, 6]
  b = [2, 3, 7, 5, 8]
  months = ["Jan", "Feb", "Mar", "Apr", "May"]
  cols = [{
    "id": "label",
    "label": "Customer",
    "width": 150
  }, {
    "id": "amount",
    "label": "Amount",
    "width": 112
  }]
  records = state["grid_rows"] ?? showcase_rows()
  cell = state["cell"] ?? {}
  sort = state["sort"] ?? {}
  items = range(1, 9).map(fn(i) { text("Entry " + str(i), {"height": 26}) })
  doc = state["doc"] ?? {"blocks": md_edit_parse("# Notes\n\nWrite here."), "focus": 0}
  blocks = doc["blocks"]
  win = state["window"] ?? [0, 7]
  match state["example"] {
    "node" => node("box", {"gap": 2}, [text("Total", {})]),
    "column" => column({"gap": 3}, [h2("Northwind"), muted("Product studio")]),
    "row" => row(
      {"gap": 2, "align": "center"},
      [initial_avatar("A", "accent.base", 32), text("Ada", {})]
    ),
    "stack" => stack({}, [skeleton(140, 46), text("Layer 2", {"weight": "bold"})]),
    "text" => text(
      "Total",
      {"size": 4, "weight": "semibold"}
    ),
    "icon" => row(
      {"align": "center", "gap": 2},
      [text("Details", {}), icon(
        "chevron_down",
        {
          "width": 20,
          "height": 20,
          "fg": "text.default"
        }
      )]
    ),
    "spacer" => row(
      {"width": "100%", "align": "center"},
      [h2("Draft"), spacer(), button("Save", "save")]
    ),
    "divider" => column({"gap": 3}, [
      h2("Overview"),
      divider(),
      muted("Updated today")
    ]),
    "scroll" => scroll({"height": 108}, [column({"gap": 3}, items)]),
    "list" => list({"height": 108}, 26, items),
    "list_window" => list_window({"height": 108}, 26, 8, [], items.slice(win[0], win[1] + 1), "window"),
    "input" => input(value, "edit", {"placeholder": "Your name"}),
    "button" => button("Save", "save"),
    "image" => image("public/images/feed/1.png", 200, 110),
    "avatar" => avatar("public/images/avatar.jpg", 52),
    "canvas" => canvas(300, 104, [[
      3,
      "accent.base",
      100,
      52,
      40
    ], [3, "success.base", 170, 52, 26]]),
    "audio" => row(
      {"gap": 3, "align": "center"},
      [
        media_button(on, "toggle", {}),
        text("Chime.wav", {}),
        audio("public/sounds/chime.wav", {"playing": on}, {"ended": "stop"})
      ]
    ),
    "video" => column({"gap": 2}, [
      video("public/video/pulse.gif", {"playing": on}, {
        "width": 220,
        "height": 120
      }, {"ended": "stop"}),
      media_button(on, "toggle", {})
    ]),
    "keyed" => keyed("invoice:412", row({"gap": 2}, [text("Invoice 412", {}), badge("Paid", "success")])),
    "with_state" => with_state({"count": n}, button("Count  " + str(n), "save")),
    "bp" => bp(w),
    "bp_min" => bp_min(w, "md"),
    "bp_px" => bp_px("md"),
    "h1" => h1("Todo"),
    "h2" => h2("Invoices"),
    "muted" => muted("3 left"),
    "text_interned" => text_interned(
      "@ada",
      {"fg": "text.muted", "size": 1}
    ),
    "control" => control({
      "key": "cb:1",
      "tone": "accent",
      "size": "md",
      "on": {"click": "save"},
      "a11y": {"role": "button"},
      "c": [text("Save", {})]
    }),
    "stateful" => stateful({"pad": 3}, TONES["ghost"], {"click": "go"}),
    "tone_resting" => tone_resting(TONES["quiet"], true),
    "a11y_props" => a11y_props({
      "props": {"id": 4},
      "a11y": {"role": "tab", "selected": true}
    }),
    "control_metrics" => control_metrics("sm"),
    "control_text_size" => control_text_size("lg"),
    "control_px" => control_px("md", "compact"),
    "icon_box_px" => icon_box_px("md"),
    "checkbox_box_px" => checkbox_box_px("md"),
    "size_spec" => size_spec("sm"),
    "button_variant" => button_variant("Publish", "publish", "accent.base", "accent.on"),
    "secondary_button" => secondary_button("Clear done", "clear_done"),
    "danger_button" => danger_button("Delete", "destroy"),
    "ghost_button" => ghost_button("Dismiss ×", "remove"),
    "icon_button" => row(
      {"align": "center", "gap": 2},
      [h2("September"), icon_button("›", "nav", {"delta": 1})]
    ),
    "loading_button" => loading_button("Load 5 000 more", "more", "more"),
    "local_button" => with_state(
      {"count": n},
      row(
        {"gap": 3},
        [local_button("+", "state.count += 1; value.text = str(state.count)", "save"), keyed(
          "value",
          text(str(n), {})
        )]
      )
    ),
    "theme_toggle" => theme_toggle(),
    "split_button" => split_button("Save", "save", {
      "items": [{"id": "as", "label": "Save as"}],
      "open": on,
      "on_toggle": "toggle",
      "on_pick": "pick"
    }),
    "popconfirm" => popconfirm(danger_button("Delete", "toggle"), on, {
      "on_cancel": "stop",
      "on_confirm": "stop",
      "question": "Delete draft?"
    }),
    "toggle_group" => toggle_group(["Bold", "Italic"], chosen, "mark"),
    "checkbox" => checkbox("Send a copy", on, "toggle", {}),
    "switch" => switch("Notify me", on, "toggle", {}),
    "radio" => radio("Net 30", on, "toggle", {}),
    "radio_group" => radio_group(["Net 30", "Net 60"], choice, "pick", {"key": "terms"}),
    "textarea" => textarea(value, "edit", {"rows": 3}),
    "text_link" => text_link("Sign out", "sign_out", {}),
    "field" => field("Name", value, "edit"),
    "form" => form([field("Name", value, "edit")], "Save", "save"),
    "sized_input" => sized_input(time, "time", 88),
    "select" => select([
      "EUR",
      "GBP",
      "USD"
    ], choice, on, "toggle", "pick"),
    "select_option" => select_option("EUR", on, "toggle", 160),
    "dropdown" => dropdown(
      secondary_button("Options", "toggle"),
      [select_option("Print", false, "pick", 150), select_option("Copy", false, "pick", 150)],
      on
    ),
    "slider" => slider(level, 0, 100, "level"),
    "range_slider" => range_slider(state["lo"] ?? 20, state["hi"] ?? 75, 0, 100, "range", {
      "low_label": "From",
      "high_label": "To"
    }),
    "combobox" => combobox([
      "London",
      "Lisbon",
      "Paris",
      "Lyon"
    ], choice, {
      "open": on,
      "on_toggle": "toggle",
      "on_pick": "pick",
      "on_change": "edit",
      "query": value
    }),
    "combo_filter" => combo_filter(["Lyon", "Lille"], "li"),
    "multi_select" => multi_select([
      "Design",
      "Code",
      "Docs"
    ].map(fn(x) { {"id": x, "label": x} }), {"ids": chosen}, on, "toggle", "mark", {"key": "topics"}),
    "tag_field" => tag_field("Labels", chosen, value, {
      "key": "labels",
      "suggest": ["design", "code", "docs"],
      "on_change": "edit",
      "on_add": "add",
      "on_remove": "remove"
    }),
    "tag_option" => tag_option("wgpu", true, 0, 3, {
      "key": "tag",
      "on_pick": "pick"
    }),
    "tag_add" => tag_add(["rust"], " GPU "),
    "tag_suggest" => tag_suggest([
      "gpu",
      "wgpu",
      "text"
    ], [], "gp", 6),
    "rating" => rating(state["stars"] ?? 3, "set_stars"),
    "currency_field" => currency_field("Total", "1500", "set_total", {
      "unit": "€",
      "hint": "1 500,00 €"
    }),
    "kbd" => row({"gap": 1}, [kbd("Ctrl"), kbd("K")]),
    "text_field" => text_field("Legal name", value, "edit", {"required": true}),
    "email_field" => email_field("Email", value, "edit", {"placeholder": "ada@example.org"}),
    "number_field" => number_field("Quantity", str(n + 1), "edit", {
      "min": 1,
      "max": 999,
      "step": 1,
      "on_step": "step"
    }),
    "textarea_field" => textarea_field("Notes", value, "edit", {"rows": 3}),
    "date_field" => date_field(picker),
    "datetime_field" => datetime_field(picker),
    "date_range_field" => date_range_field(picker),
    "email_valid" => email_valid?("ada@meridian.test"),
    "number_within" => number_within?("35", 1, 999),
    "number_stepped" => number_stepped("35", 1, {
      "min": 1,
      "max": 999,
      "step": 5
    }),
    "field_shell" => field_shell("Reference", input(value, "edit"), {"hint": "Your order number"}),
    "password_field" => password_field("Password", value, "edit", {
      "shown": on,
      "on_reveal": "toggle"
    }),
    "otp_field" => otp_field("Code", value, {
      "digits": 6,
      "on_input": "otp",
      "key": "otp"
    }),
    "otp_take" => otp_take("48", "2915", {"digits": 6}),
    "field_error" => field_error("ada", fn(x) { email_valid?(x) }, "Enter an email address", {}),
    "file_field" => file_field("Attach", "png,jpg", "took_file", {"max": 2000000}),
    "file_drop" => file_drop("Drop a picture", "png,jpg", "took_file", {"over": false}),
    "attachment_card" => attachment_card("invoice.pdf", "212 KB", {"badge": text("PDF", {})}),
    "pick_prop" => pick_prop("png,jpg", {"max": 2000000}),
    "markdown" => markdown("# Notebook\n\nA **live** paragraph with *emphasis*.", {"width": w}),
    "markdown_file" => markdown_file("app/docs/components.md", {"width": w}),
    "md_blocks" => md_blocks("# Hello", 320),
    "markdown_editor" => markdown_editor(doc, md_edit_events("md").merge({
      "width": w,
      "key": "doc"
    })),
    "markdown_editor_bar" => markdown_editor_bar(doc, md_edit_events("md")),
    "markdown_editor_step" => markdown_editor_step(doc, "submit", {
      "props": {"block": 1},
      "payload": "Title"
    }),
    "md_edit_parse" => md_edit_source(md_edit_parse("## Heading")),
    "md_edit_set" => md_edit_set(blocks, 1, "## Title", md_edit_fresh(blocks)),
    "md_edit_split" => md_edit_split(blocks, 1, md_edit_fresh(blocks)),
    "md_edit_kind" => md_edit_kind(blocks, 1, "h2"),
    "md_edit_put" => md_edit_put(blocks, 1, {
      "id": 9,
      "kind": "p",
      "t": "A paragraph"
    }),
    "md_edit_events" => md_edit_events("note"),
    "md_edit_check" => md_edit_check(md_edit_parse("- [ ] Note"), 1),
    "md_edit_table" => md_edit_table(1),
    "md_edit_shift" => md_edit_shift(blocks, 1, 1),
    "md_edit_remember" => md_edit_remember(doc, "change", 1, 20),
    "md_edit_tools" => md_edit_tools(),
    "md_edit_attach" => md_edit_attach(
      doc,
      {"name": "notes.txt", "path": "notes.txt"}
    ),
    "md_src" => md_src("eui-asset:photo"),
    "calendar" => calendar(month, [day], "", "", "date", "month"),
    "date_picker" => date_picker(month, day, "date", "month"),
    "datetime_picker" => datetime_picker(
      month,
      day,
      time,
      state["hour"] == true,
      state["minute"] == true,
      "date",
      "month",
      "hour",
      "minute",
      "hour_pick",
      "minute_pick"
    ),
    "time_select" => time_select(
      time,
      state["hour"] == true,
      state["minute"] == true,
      "hour",
      "minute",
      "hour_pick",
      "minute_pick"
    ),
    "date_range_picker" => date_range_picker(month, day, "2026-09-20", "date", "month"),
    "day_cell" => column({"width": 42}, [day_cell(day, "8", true, false, "pick")]),
    "day_blank" => {
      "k": "box",
      "s": {"display": "grid", "width": 280},
      "p": {"columns": 7},
      "c": [
        day_blank(),
        day_blank(),
        day_cell("2026-09-01", "1", true, false, "pick"),
        day_cell("2026-09-02", "2", false, false, "pick")
      ]
    },
    "weekday_header" => weekday_header(),
    "month_label" => month_label("2026-09"),
    "month_shift" => month_shift("2026-09", 1),
    "weekday_index" => weekday_index(DateTime.parse("2026-09-01")),
    "two_digits" => two_digits(7),
    "labelled" => labelled("Due date", date_picker(month, day, "date", "month")),
    "card" => card({"gap": 2}, [
      h2("Sales"),
      muted("This quarter"),
      progress(0.65)
    ]),
    "tabs" => tabs(["Overview", "Inputs", "Data"], choice, "pick"),
    "dialog" => dialog(
      "Delete this?",
      [muted("This cannot be undone.")],
      [secondary_button("Cancel", "close"), danger_button("Delete", "close")],
      {"width": 340}
    ),
    "sheet" => sheet("right", [h2("Filters"), checkbox("Active", on, "toggle", {})], {
      "width": 240,
      "on_close": "close"
    }),
    "drawer" => drawer([sidebar(["Inbox", "Sent"], choice, "pick")], {"on_close": "close"}),
    "popover" => popover(button("Help", "toggle"), [tooltip("Ctrl+K")], on),
    "toolbar" => toolbar([ghost_button("Undo", "undo"), ghost_button("Redo", "redo")]),
    "accordion" => accordion([
      {
        "id": "about",
        "title": "About",
        "children": [muted("Made with EUI")]
      },
      {
        "id": "more",
        "title": "Details",
        "children": [muted("Drawn by the client")]
      }
    ], choice, "pick"),
    "stepper" => stepper([
      "Cart",
      "Address",
      "Payment"
    ], 1),
    "menu" => menu(["Rename", "Duplicate", "Delete"], "pick"),
    "tooltip" => tooltip("Ctrl+K"),
    "segmented" => segmented([
      "Day",
      "Week",
      "Month"
    ], choice, "pick"),
    "context_menu" => context_menu(
      secondary_button("Right-click here", "toggle"),
      ["Duplicate", "Print", "Delete"],
      on,
      "toggle",
      "pick",
      {"on_close": "stop"}
    ),
    "command_palette" => command_palette(value, commands, state["at"] ?? 0, {
      "key": "search",
      "width": 340,
      "on_change": "edit",
      "on_key": "key",
      "on_pick": "pick",
      "on_close": "close",
      "on_submit": "save"
    }),
    "command_match" => command_match(commands, "op"),
    "split_pane" => split_pane({
      "key": "ws",
      "dir": "row",
      "size": w,
      "cross": 110,
      "fraction": state["split"] ?? 500,
      "on_drag": "split",
      "a": fn(px) { card({}, [text("Files", {})]) },
      "b": fn(px) { card({}, [text("Preview", {})]) }
    }),
    "split_sizes" => split_sizes(806, 500, 80, 80, 6),
    "split_at" => split_at(806, 603, 80, 80, 6),
    "split_span" => split_span(806, 6),
    "split_event" => split_event({"split": 500}, {"payload": [120, 0]}, "split", "row", 360, 80, 80, 6),
    "pane_bp" => pane_bp(505),
    "pane_min" => pane_min(505, "lg"),
    "pane_px" => pane_px("md"),
    "navbar" => navbar("Needle", ["Home", "Search"], choice, "pick"),
    "sidebar" => sidebar(["Inbox", "Sent"], choice, "pick"),
    "breadcrumb" => breadcrumb([{
      "label": "app",
      "path": "/"
    }, {"label": "invoices", "path": "/invoices"}], "go"),
    "pagination" => pagination(state["page"] ?? 2, 9, "page"),
    "tree_view" => tree_view([{
      "id": "app",
      "label": "App",
      "children": [{
        "id": "code",
        "label": "Main",
        "children": []
      }]
    }], on ? [] : ["app"], "toggle", 0),
    "table_header" => table_header([
      "Ref",
      "Client",
      "Amount"
    ], [80, 120, 100]),
    "table_row" => table_row("A1", [
      "A1",
      "Ada",
      "€ 120"
    ], [80, 120, 100]),
    "data_grid" => data_grid(cols, records, cell, state["editing"] ?? {}, sort, "cell", "sort", "write", "key"),
    "grid_header" => grid_header(cols, state["sort"] ?? {
      "col": "amount",
      "dir": "asc"
    }, "sort"),
    "grid_row" => grid_row(records[0], cols, cell, state["editing"] ?? {}, "cell", "write", "key"),
    "grid_cell" => grid_cell("one", cols[0], "Invoice A", true, false, false, "pick", "edit", "key"),
    "grid_col_editable" => grid_col_editable({
      "id": "ref",
      "editable": false
    }),
    "grid_col_align" => grid_col_align({
      "id": "amount",
      "align": "end"
    }),
    "grid_sort_rows" => grid_sort_rows(records, "amount", "asc"),
    "stat" => stat("Nodes", "14", "primitives"),
    "chip" => chip("invoices", "remove_filter", {"id": "invoices"}),
    "badge" => badge("10 000 rows", "info"),
    "progress" => progress(0.62),
    "skeleton" => column({"gap": 3}, [
      skeleton(140, 20),
      skeleton(320, 12),
      skeleton(255, 12)
    ]),
    "code_block" => code_block("def hello(name)\n  text(name, {})\nend"),
    "multi_select_list" => multi_select_list(records, {"ids": chosen}, "mark", {"key": "inbox"}),
    "multi_select_window" => multi_select_window(fn(i) { {
      "id": str(i),
      "label": "Item " + str(i)
    } }, 20, win, {"ids": chosen}, "mark", {
      "key": "big",
      "height": 130,
      "on_window": "window"
    }),
    "selection_toggle" => selection_toggle({}, "Ada"),
    "expandable_row" => expandable_row("r1", ["Account", "€ 89"], [180, 90], on, "toggle", muted("Paid yesterday")),
    "tree_table" => tree_table(["Account", "Debit"], [180, 90], [{
      "id": "r",
      "cells": ["Sales", "€ 89"],
      "children": []
    }], [], "toggle"),
    "timeline" => timeline([
      {
        "title": "Invoice issued",
        "at": "09:12",
        "body": "Created by Marie"
      },
      {
        "title": "Payment received",
        "at": "15:30",
        "tone": "success.base"
      }
    ]),
    "diff_view" => diff_view([
      {
        "kind": "del",
        "text": "old",
        "old": 1
      },
      {
        "kind": "add",
        "text": "new",
        "new": 1
      },
      {
        "text": "same",
        "old": 2,
        "new": 2
      }
    ]),
    "filter_builder" => filter_builder(
      {"op": "and", "items": []},
      {
        "fields": ["Name"],
        "on_op": "pick",
        "on_add": "add",
        "on_add_group": "group",
        "on_remove": "remove"
      }
    ),
    "draggable" => draggable("card-7", "cards", {
      "pad": 3,
      "bg": "surface.raised"
    }, [h2("Drag me")], {}),
    "drag_grip" => row(
      {"align": "center", "gap": 3},
      [drag_grip("Reorder"), text("Move this task", {})]
    ),
    "drop_zone" => drop_zone("cards", {
      "min_height": 80,
      "bg": "surface.sunken"
    }, "over", "dropped", [muted("Drop here")], {}),
    "drag_slot" => drag_slot({"payload": [
      2,
      0,
      3
    ]}),
    "board_move" => board_move({
      "todo": ["card-7"],
      "doing": []
    }, "card-7", "doing", 0),
    "toast" => toast("Saved", "success"),
    "banner" => banner("Served by Soli, drawn by EUI.", "info", "Open sheet", "sheet"),
    "spinner" => spinner(),
    "spinner_sized" => spinner_sized(14),
    "empty_state" => empty_state("No invoices yet", "They will appear here.", "New invoice", "new"),
    "chart_line" => chart_line("rev", a, 320, 140),
    "chart_area" => chart_area("rev", a, 320, 140),
    "chart_bar" => chart_bar("rev", a, 320, 140),
    "chart_donut" => chart_donut("mix", [
      5,
      3,
      2
    ], ["Design", "Code", "Docs"], 172, 172),
    "chart_points" => chart_points([
      3,
      7,
      4
    ], 320, 120),
    "chart_grid" => canvas(320, 120, chart_grid(320, 120)),
    "chart_max" => chart_max([
      3,
      7,
      4
    ]),
    "flatten_points" => flatten_points([[0, 10], [8, 4]]),
    "chart_multi_line" => chart_multi_line("rev", [a, b], ["Paris", "Lyon"], 320, 140),
    "chart_grouped_bar" => chart_grouped_bar("q", [a, b], ["Plan", "Actual"], months, 320, 140),
    "chart_stacked_bar" => chart_stacked_bar("mix", [a, b], ["Plan", "Actual"], months, 320, 140),
    "chart_ranked_bar" => chart_ranked_bar("top", [
      {"label": "Lyon", "value": 42},
      {"label": "Nice", "value": 30},
      {"label": "Paris", "value": 22}
    ], 320, 160),
    "chart_diverging_bar" => chart_diverging_bar("delta", [
      {"label": "Jan", "value": -12},
      {"label": "Feb", "value": 24}
    ], 320, 160),
    "chart_candle" => chart_candle("px", [
      [14, 19, 12, 17],
      [17, 22, 10, 13],
      [13, 19, 12, 16]
    ], 320, 160),
    "chart_extent" => chart_extent([[
      14,
      19,
      12,
      17
    ]]),
    "chart_heatmap" => chart_heatmap("busy", [[
      2,
      4,
      8
    ], [6, 9, 3]], ["Mon", "Tue", "Wed"], ["AM", "PM"], 320, 150),
    "chart_dumbbell" => chart_dumbbell("gap", [{
      "label": "Lyon",
      "from": 12,
      "to": 31
    }], 320, 160),
    "chart_gantt" => chart_gantt("plan", [{
      "label": "Spec",
      "start": 0,
      "span": 3
    }], 320, 160),
    "chart_funnel" => chart_funnel("signup", [
      {"label": "Visits", "value": 900},
      {"label": "Trial", "value": 410},
      {"label": "Paid", "value": 120}
    ], 320, 180),
    "chart_waterfall" => chart_waterfall("pnl", [
      {
        "label": "Open",
        "delta": 100,
        "total": true
      },
      {"label": "Ads", "delta": -35},
      {"label": "New", "delta": 24}
    ], 320, 160),
    "chart_box" => chart_box("lat", [{
      "label": "A",
      "min": 4,
      "q1": 9,
      "median": 12,
      "q3": 18,
      "max": 30
    }], 320, 160),
    "chart_sparkline" => chart_sparkline([
      3,
      7,
      4,
      9,
      6
    ], 80, 20),
    "stat_spark" => stat_spark("Revenue", "42 k€", "+8%", a, 160),
    "chart_legend" => chart_legend(["Paris", "Lyon"]),
    "chart_stream" => chart_stream([a, b], ["Lyon", "Paris"], 320, 150, months),
    "chart_strip" => chart_strip(a, 12, 320, 30),
    "chart_role" => chart_role(2),
    "chart_scale_ticks" => chart_scale_ticks(0, 90),
    "chart_x_axis_bands" => chart_x_axis_bands(["Q1", "Q2"], chart_spans([60, 180], 240)),
    "chart_value_axis" => chart_value_axis(0, 90, 320, 4),
    "chart_grid_v" => canvas(320, 120, chart_grid_v(320, 120, 6)),
    "chart_spans" => chart_spans([
      20,
      60,
      100
    ], 320),
    "chart_framed" => chart_framed(
      chart_scale_ticks(0, 90),
      chart_x_axis_points(["A", "B"], 260),
      320,
      140,
      34,
      canvas(250, 80, chart_grid(250, 80))
    ),
    "chart_plot_h" => chart_plot_h(160),
    "media_button" => media_button(on, "toggle", {}),
    "media_scrubber" => media_scrubber(300, level * 1000, 100000, "seek", {
      "id": 1,
      "w": 300
    }),
    "media_clock" => media_clock(67000),
    "vu_meter" => vu_meter(
      [72, 58],
      {"peak": 91, "label": "Master"}
    ),
    "vu_strip" => vu_strip(
      72,
      {"axis": "v", "segments": 12}
    ),
    "vu_scale" => vu_scale({}),
    "scene" => scene(
      {"playing": true, "uniforms": [
        0,
        0,
        0,
        0,
        0.36,
        0.72,
        0.95,
        1
      ]},
      {
        "width": 240,
        "height": 180,
        "bg": "surface.sunken"
      }
    ),
    "post_card" => post_card(feed_post(1), on, {}, 148),
    "post_media" => column({}, post_media(feed_post(3), {})),
    "post_action" => post_action("♥", on ? 13 : 12, "toggle", {"id": 1}, on),
    "initial_avatar" => initial_avatar("A", "accent.base", 40),
    "avatar_group" => avatar_group([
      {"initial": "M"},
      {"initial": "A"},
      {"initial": "J"},
      {"initial": "L"}
    ], {"max": 3}),
    "vu_zone" => vu_zone(11, 12),
    "md_doc_rows" => md_doc_rows("app/docs/components.md", 320)["heights"].slice(0, 8),
    "md_edit_source" => md_edit_source(blocks),
    "md_edit_merge" => md_edit_merge(blocks, 2),
    "md_edit_wrap" => md_edit_wrap(blocks, 2, "**"),
    "md_edit_drop" => md_edit_drop(blocks, 2),
    "md_edit_mine" => md_edit_mine?("note", "note_change"),
    "md_edit_what" => md_edit_what("note", "note_change"),
    "md_edit_cell" => md_edit_cell([md_edit_table(1)], 1, 0, 0, "Item"),
    "md_edit_row_add" => md_edit_row_add([md_edit_table(1)], 1),
    "md_edit_col_add" => md_edit_col_add([md_edit_table(1)], 1),
    "md_edit_move_to" => md_edit_move_to(blocks, 1, 2),
    "md_edit_undo" => md_edit_undo(md_edit_remember(doc, "change", 1, 20)),
    "md_edit_redo" => md_edit_redo(md_edit_undo(md_edit_remember(doc, "change", 1, 20))),
    "md_edit_slash_hits" => md_edit_slash_hits("/tab"),
    "md_edit_wants" => md_edit_wants?({"awaiting": "photo"}, {"payload": {"upload": "photo"}}),
    "md_fit" => md_fit(1600, 1200, 800),
    "field_label" => field_label("Customer name"),
    "select_sized" => select_sized(
      ["Paris", "London"],
      choice.blank? ? "Paris" : choice,
      on,
      "toggle",
      "pick",
      150,
      false,
      {}
    ),
    "tag_remove" => tag_remove(["Design", "Code"], 0),
    "number_valid" => number_valid?("48.50"),
    "otp_clean" => otp_clean("15 25-42", {"digits": 6}),
    "otp_pop" => otp_pop("923"),
    "otp_jump" => otp_jump("9234", 2),
    "otp_apply" => otp_apply("92", "text_input", "34", {}, {"digits": 6}),
    "bulk_bar" => bulk_bar({"ids": ["a", "b"]}, 5, [], "close", {}),
    "selection_count" => selection_count({"ids": ["a", "b"]}, 5),
    "selection_mark" => selection_mark({"ids": ["a"]}, 5),
    "filter_apply" => filter_apply(
      records,
      {"op": "and", "items": [{
        "field": "label",
        "cmp": "is",
        "value": "Ada"
      }]}
    ),
    "chip_remove" => row({"gap": 2}, [text("Design", {}), chip_remove("close", {"id": "a"}, "Design")]),
    "alert" => alert("Saved", "Your draft is ready.", "close", {"width": 340}),
    "drag_grip_style" => drag_grip_style(true),
    "nav_page" => nav_page(on ? "second" : "first", button(on ? "Back" : "Continue", "toggle")),
    "nav_top" => nav_top(nav_push({}, "invoices")),
    "math" => math("E=mc^2", {"display": true}),
    "score" => score("{ c'4 d' e' f' }", {"width": 340}),
    "shared_element" => nav_page(on ? "details" : "list", row(
      {"gap": 3, "align": "center"},
      on ? [button("Back", "toggle"), shared_element("avatar", initial_avatar("A", "accent.base", 72))] : [
        shared_element("avatar", initial_avatar("A", "accent.base", 36)),
        button("Open profile", "toggle")
      ]
    )),
    _ => muted("Unknown example"),
  }
end

def showcase_view(state)
  sample = showcase_sample(state)
  widget = sample
  if sample.class != "hash" || sample["k"].nil?
    widget = text(
      str(sample).substring(0, str(sample).length().clamp(0, 340)),
      {"size": 1, "fg": "text.default"}
    )
  end
  widget = button("Show again", "close") if state["closed"] == true
  if widget["k"] == "overlay"
    return stack(
      {
        "width": "100%",
        "height": "100%",
        "bg": "surface.base"
      },
      [widget]
    )
  end

  children = [widget]
  if state["notice"].present?
    suffix = state["n"] > 0 ? " · " + state["n"].to_s : ""
    children = children.concat([muted(state["notice"] + suffix)])
  end
  column(
    {
      "width": "100%",
      "height": "100%",
      "justify": "center",
      "align": "center",
      "bg": "surface.base"
    },
    [column(
      {
        "width": 360,
        "max_width": "100%",
        "gap": 3
      },
      children
    )]
  )
end
