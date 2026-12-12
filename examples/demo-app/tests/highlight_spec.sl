describe("Markdown code highlighting", fn() {
  test("a fence works without the editor and accepts a highlighter", fn() {
    assert_eq(md_code_options("42", "soli")["spans"], null)
    assert_eq(md_code_options("42", "soli", code_spans)["spans"], [0, 2, "warning.base"])
  })
  test("spans after Unicode text use UTF-8 byte positions", fn() {
    assert_eq(code_spans("# é\n42"), [0, 4, "text.disabled", 5, 2, "warning.base"])
  })
})
