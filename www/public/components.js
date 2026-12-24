// Each live example owns its WebAssembly window and socket. Removing the
// frame releases both, even if the user leaves during the initial download.
function runExample(stage, example, version) {
    const frame = document.createElement("iframe");
    frame.title = example.dataset.example;
    const url = new URL("/eui/showcase.html", location.href);
    // The local proxy does not forward upgrades. Run the client on the
    // demo host there so its WebSocket still has a matching Origin.
    if (location.hostname === "eui.solisoft.test") url.hostname = "eui-data.solisoft.test";
    url.search = new URLSearchParams({ example: frame.title, v: version });
    frame.src = url;
    stage.querySelector("iframe")?.remove();
    stage.append(frame);
}

function bind() {
    const root = document.querySelector("#catalogue[data-build]");
    if (!root || root.dataset.ready) return;
    root.dataset.ready = "true";
    const find = selector => root.querySelector(selector);
    const search = find("input");
    const family = find("select");
    const groups = [...root.querySelectorAll(".example-family")];
    const cards = [...root.querySelectorAll(".example")];
    const dialog = find("dialog");
    const stage = find(".example-stage");
    const run = find("[data-run]");
    const copy = find("[data-copy]");
    let current, visible = cards;
    const normalize = s => s.toLowerCase().replace(/[-_]/g, " ");
    const terms = new Map(cards.map(card => [card, normalize(
        card.dataset.example + " " + card.querySelector(".signature").textContent +
        " " + card.closest(".example-family").querySelector("h2").textContent
    )]));

    function filter() {
        const words = normalize(search.value).trim().split(/\s+/);
        visible = cards.filter(card => {
            const matches = !family.value || card.closest(".example-family").id === "family-" + family.value;
            card.hidden = !matches || !words.every(word => terms.get(card).includes(word));
            return !card.hidden;
        });
        for (const group of groups) group.hidden = !group.querySelector(".example:not([hidden])");
        for (const link of root.querySelectorAll("[data-family]")) {
            link.setAttribute("aria-current", String(link.dataset.family === family.value));
        }
        find("output").textContent = visible.length + (visible.length === 1 ? " example" : " examples");
        find(".no-matches").hidden = visible.length > 0;
    }

    function choose(value) {
        family.value = value;
        filter();
        find(".browser-tools").scrollIntoView();
    }

    function show(card) {
        current = card;
        find("#example-title").textContent = card.dataset.example;
        stage.replaceChildren(card.querySelector("picture").cloneNode(true));
        find("[data-info]").replaceChildren(card.querySelector(".example-info").cloneNode(true));
        find("[data-prev]").disabled = find("[data-next]").disabled = visible.length < 2;
        copy.textContent = "Copy code";
        run.textContent = "Run live";
        dialog.showModal();
        dialog.scrollTop = 0;
        history.replaceState(history.state, "", "#" + card.id);
    }

    function move(delta) {
        show(visible[(visible.indexOf(current) + delta + visible.length) % visible.length]);
    }

    for (const card of cards) {
        card.querySelector("summary").onclick = event => {
            event.preventDefault();
            show(card);
        };
    }
    find(".browser-tools").hidden = false;
    search.oninput = filter;
    family.onchange = () => choose(family.value);
    find(".family-nav").onclick = event => {
        const link = event.target.closest("[data-family]");
        if (!link || event.metaKey || event.ctrlKey) return;
        event.preventDefault();
        choose(link.dataset.family);
    };
    find(".no-matches button").onclick = () => {
        search.value = "";
        choose("");
        search.focus();
    };
    run.onclick = () => {
        runExample(stage, current, root.dataset.build);
        run.textContent = "Restart";
    };
    copy.onclick = async () => {
        const code = find("[data-info] pre");
        try {
            await navigator.clipboard.writeText(code.textContent);
            copy.textContent = "Copied";
        } catch {
            window.getSelection().selectAllChildren(code);
            copy.textContent = "Code selected";
        }
    };
    find("[data-prev]").onclick = () => move(-1);
    find("[data-next]").onclick = () => move(1);
    find("[data-close]").onclick = () => dialog.close();
    dialog.onclose = () => {
        stage.replaceChildren();
        if (location.hash === "#" + current.id) history.replaceState(history.state, "", location.pathname + location.search);
    };
    dialog.onkeydown = event => {
        if (event.key === "ArrowLeft") move(-1);
        if (event.key === "ArrowRight") move(1);
    };
    filter();
    const linked = cards.find(card => "#" + card.id === location.hash);
    if (linked) show(linked);
}

document.addEventListener("keydown", event => {
    if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) return;
    const input = document.querySelector("#catalogue input");
    if (!input || input === document.activeElement || document.querySelector("dialog[open]")) return;
    event.preventDefault();
    input.focus();
});
document.addEventListener("soli:load", bind);
bind();
