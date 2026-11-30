// SPDX-License-Identifier: MIT
// The search page: runs the query in ?q= through Pagefind's index and lists
// the matching pages, each with its best-matching sections.

const base = document.documentElement.dataset.base;
const query = (new URLSearchParams(location.search).get("q") ?? "").trim();
const input = document.getElementById("search-q");
const status = document.getElementById("search-status");
const list = document.getElementById("search-results");
input.value = query;

function item(url, title, excerpt) {
  const li = document.createElement("li");
  const a = document.createElement("a");
  a.href = url;
  a.textContent = title;
  li.append(a);
  if (excerpt) {
    const p = document.createElement("p");
    p.className = "excerpt";
    // Pagefind escapes page text and marks the matches with <mark>.
    p.innerHTML = excerpt;
    li.append(p);
  }
  return li;
}

if (query) {
  status.textContent = "Searching…";
  try {
    const pagefind = await import(`${base}pagefind/pagefind.js`);
    await pagefind.options({ baseUrl: base });
    const search = await pagefind.search(query);
    const pages = await Promise.all(search.results.slice(0, 30).map((r) => r.data()));
    for (const page of pages) {
      const sections = page.sub_results.filter((s) => s.url !== page.url).slice(0, 3);
      // With sections listed, their excerpts say where the match is.
      const li = item(page.url, page.meta.title, sections.length ? null : page.excerpt);
      if (sections.length) {
        const ul = document.createElement("ul");
        for (const s of sections) ul.append(item(s.url, s.title, s.excerpt));
        li.append(ul);
      }
      list.append(li);
    }
    const n = search.results.length;
    status.textContent = n === 0
      ? "No page matches the search."
      : `${n} page${n === 1 ? "" : "s"} match${n === 1 ? "es" : ""} the search${n > 30 ? "; the first 30 are shown" : ""}.`;
  } catch (error) {
    status.textContent = `Search failed: ${error.message}`;
  }
} else {
  input.focus();
}
