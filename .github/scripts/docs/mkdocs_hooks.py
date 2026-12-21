"""MkDocs hooks that let the docs render on GitHub and on the site without edits.

The landing page is README.md, included at build time. Relative links that are
valid on GitHub but not inside the site (README links into `docs/`, links from
a doc to files outside `docs/`) are rewritten here, so the docs stay untouched
and strict mode keeps checking every link the docs own.
"""

import posixpath
import re
from pathlib import Path

from mkdocs.structure.files import File

LINK = re.compile(r"\]\(([^)\s]+)\)")


def on_files(files, config):
    """Add the generated landing page, whose content is README.md."""
    readme = Path(config.config_file_path).parent / "README.md"
    text = readme.read_text(encoding="utf-8")
    files.append(File.generated(config, "index.md", content=text))
    return files


def on_page_markdown(markdown, page, config, files):
    """Rewrite the links of one page; README gets an edit link to itself."""
    repo = config.repo_url.rstrip("/")
    src = page.file.src_uri
    from_root = src == "index.md"
    if from_root:
        page.edit_url = repo + "/edit/main/README.md"
    base = "" if from_root else posixpath.join("docs", posixpath.dirname(src))
    return rewrite_links(markdown, base, from_root, repo + "/blob/main/")


def rewrite_links(markdown, base, from_root, blob):
    """Rewrite relative links outside fenced code; return the new text."""
    out, fenced = [], False
    for line in markdown.split("\n"):
        if line.lstrip().startswith("```"):
            fenced = not fenced
        elif not fenced:
            line = LINK.sub(
                lambda m: "](" + resolve(m.group(1), base, from_root, blob) + ")", line
            )
        out.append(line)
    return "\n".join(out)


def resolve(target, base, from_root, blob):
    """Return the link target as it must read on the site."""
    if "://" in target or target.startswith(("mailto:", "#", "/")):
        return target
    path, hash_, fragment = target.partition("#")
    result = posixpath.normpath(posixpath.join(base, path))
    if result.startswith("docs/"):
        return result[5:] + hash_ + fragment if from_root else target
    return blob + result + hash_ + fragment
