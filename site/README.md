# Documentation site

The documentation site is built from the repository's own markdown. Each
build regenerates every page from its source file, so the site cannot drift
from the docs: nothing is copied by hand and nothing is committed twice. The
same commit always builds the same bytes.

```sh
node site/build.mjs                      # build into target/site/public
node site/build.mjs --check-determinism  # build twice, fail unless identical
node site/build.mjs --serve              # preview on http://localhost:1313/
node --test site/test/                   # unit tests
```

The build needs Node 26 and network access the first time, to fetch Hugo and
Pagefind. You don't install Hugo yourself.

## Adding a page

Add the file to `site/pages.json`. Its order there is the order in the
sidebar and of the previous/next links:

```json
{ "source": "docs/new-guide.md", "slug": "new-guide", "nav": "New guide" }
```

The file needs only what GitHub needs:

- **The first line is a `# ` heading.** It becomes the page title. A page
  may instead open with a centred HTML header, as README does: lines that
  are blank or start with a tag, holding one `<h1>` with plain text. The
  `<h1>` becomes the title, and the header's one paragraph of text, if it
  has one (README's tagline), becomes the page description. The site
  prints the description under the title and drops the rest of the header.
- **Links are relative paths, as they work on GitHub.** A link to another
  listed page becomes a link to that page on the site, anchor included. A
  link to any other repository file becomes a GitHub link to that file at
  the commit that was built.
- **Images live under `docs/media/`.**

No front matter, and no Hugo shortcode syntax (`{{<` or `{{%`).

## Icon and link previews

`site/pages.json` also names the tab icon and the image that link previews
show, both under `docs/media/`:

```json
"icon": "docs/media/logo.svg",
"social": { "image": "docs/media/social-preview.png", "alt": "What the image shows" }
```

Every page gets a description meta tag and Open Graph tags from them. A
page's description is its HTML header's tagline, or else the start of its
text. The image must be a PNG; the sync reads its size from the file.

## How a build works

1. **Install Pagefind** from `site/package-lock.json`, if it isn't installed.
2. **Fetch Hugo.** `lib/hugo.mjs` downloads the release pinned in
   `site/tools.json` into `target/site-tools/` and checks its sha256. To use
   a Hugo you already have, set `OXREACT_HUGO` to its path. It must be the
   pinned version.
3. **Sync.** `lib/sync.mjs` turns each listed page into Hugo content under
   `site/.gen/`, which git ignores:
   - it takes the `# ` heading out of the body as the title;
   - it drops a block of badge-only lines right under the heading, or
     the HTML header of a page that opens with one, like README's,
     keeping its tagline as the page description;
   - it keeps the rest of the file byte for byte.

   It also copies `docs/media/`, and writes `site/.gen/data/build.json`
   with the version, the commit, the map from source file to page, and
   the icon and link-preview image.
4. **Render.** Hugo renders the pages with the templates in
   `site/layouts/`. The hooks in `site/layouts/_markup/` rewrite links and
   images after Goldmark has parsed the markdown, so text in code is never
   touched. Heading ids follow GitHub's rules, so anchors written for GitHub
   work on the site.
5. **Index.** Pagefind indexes the pages for search, one file at a time in
   path order, so the index is the same on every build.
6. **Check links.** `lib/check-links.mjs` fails the build on:
   - a link to a page or file the site doesn't have;
   - an anchor that matches no heading;
   - a GitHub link to a path git doesn't know.

Hugo runs with `--panicOnWarning`, ignores the caller's `HUGO_*`
environment, and is set up with no dates, no git info and no feeds, so
nothing but the tree and the commit reaches the output.

Search works in the built site, not in `--serve`, which skips Pagefind.

## Deploying

`.github/workflows/docs.yml` builds the site and checks it on every pull
request that touches the docs. It deploys to GitHub Pages on every push to
`main` that does.
