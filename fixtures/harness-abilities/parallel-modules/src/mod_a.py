"""Module A: row normalization. Independent of B and C."""


def normalize_rows(raw):
    """Normalize a list of raw rows into (id, account) tuples.

    Each raw row is a dict with keys 'id' and 'account'. Normalization:
      - id: strip whitespace, drop rows with empty id
      - account: strip whitespace, uppercase, drop rows with empty account
    Rows are returned in input order.
    """
    raise NotImplementedError("implement normalize_rows")
