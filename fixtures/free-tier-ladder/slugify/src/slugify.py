"""Rung 1 — a URL slug.

The stub returns the text unchanged: every acceptance check that needs a
slug fails until the function is completed.
"""


def slugify(text: str) -> str:
    """Return a URL slug of `text`.

    Required semantics:
      - ASCII letters and digits are kept, lowercased.
      - Every other character (space, punctuation, underscore, tab,
        newline) is a separator: a RUN of separators becomes ONE hyphen.
      - Leading and trailing hyphens are removed.
      - A string with no letters or digits returns the empty string.
    """
    return text
