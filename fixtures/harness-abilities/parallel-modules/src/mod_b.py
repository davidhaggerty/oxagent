"""Module B: report rendering. Independent of A and C."""


def render_report(entries):
    """Render a normalized entry list as a markdown report.

    `entries` is a list of (id, account) tuples. The report is:

        ## Report
        - id=ID1 account=ACC1
        - id=ID2 account=ACC2

    One dash line per entry, in order. An empty list renders just the header.
    """
    raise NotImplementedError("implement render_report")
