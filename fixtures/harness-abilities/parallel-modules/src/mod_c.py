"""Module C: summarization. Independent of A and B."""


def summarize(entries):
    """Return a one-line summary of the entry list.

    `entries` is a list of (id, account) tuples. The summary is:

        N entries (ids: id1, id2, ...)

    with ids comma-separated in order. An empty list gives `0 entries`.
    """
    raise NotImplementedError("implement summarize")
