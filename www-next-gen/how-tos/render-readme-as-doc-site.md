# Render a README as a doc site

`http-nu/docs` serves a README as a documentation site. Save this as `serve.nu`,
next to the README:

```nushell
use http-nu/docs *

let pages = open --raw README.md | docs split

{|req| docs serve $req {name: "My project" pages: $pages} }
```

```bash
http-nu --datastar :3001 serve.nu
```

Each second-level heading starts a new page. The site has a sidebar, a list of
its pages, links to the previous and next page, and a search box.

## Set the colours and fonts

`docs serve` uses the names of [Stellar CSS](https://data-star.dev/pro) tokens,
with sample values. Set your own with `css`:

```nushell
docs serve $req {name: "My project" pages: $pages css: (open --raw site.css)}
```

```css
:root {
  --neutral-1: #0077b6; /* the page */
  --neutral-12: #fff; /* its text */
  --primary-8: #fff; /* links */
}
```

[Documentation sites](embedded-modules#documentation-sites) lists the names.

This site is made the same way, from
[the http-nu README](https://github.com/cablehead/http-nu/blob/main/README.md)
and a few guides. Its
[script](https://github.com/cablehead/http-nu/blob/main/www-next-gen/serve.nu)
is about 40 lines.
