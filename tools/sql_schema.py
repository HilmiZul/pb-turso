#!/usr/bin/env python3
"""Canonical schema comparison helpers for the compatibility gates.

Turso stores `CREATE TABLE`/`CREATE INDEX` statements in `sqlite_schema.sql`
after re-rendering them from its AST (Turso's `Table::to_sql` has a FIXME for
this): it adds spaces around operators, uppercases SQL keywords, drops
identifier quoting when unnecessary and reorders column constraint clauses
(`NOT NULL PRIMARY KEY DEFAULT ...` instead of `PRIMARY KEY DEFAULT ... NOT
NULL`). SQLite/the Go oracle stores the submitted DDL text verbatim.

Tables are therefore compared structurally via `PRAGMA table_info` /
`table_xinfo` / `table_list` / `foreign_key_list` plus their indexes, while
index/view/trigger SQL is compared as a normalized token stream (quoted and
unquoted identifiers compare equal case-insensitively, whitespace/comments are
ignored, single-quoted literals are preserved verbatim, default expressions
are tokenized).
"""

from __future__ import annotations


def tokens(sql):
    """Return a canonical SQL token tuple, or None for a NULL definition."""
    if sql is None:
        return None
    out = []
    i = 0
    n = len(sql)
    while i < n:
        c = sql[i]
        if c.isspace():
            i += 1
            continue
        if sql.startswith("--", i):
            j = sql.find("\n", i + 2)
            i = n if j < 0 else j + 1
            continue
        if sql.startswith("/*", i):
            j = sql.find("*/", i + 2)
            i = n if j < 0 else j + 2
            continue
        if c == "'":
            j = i + 1
            while j < n:
                if sql[j] == "'":
                    if j + 1 < n and sql[j + 1] == "'":
                        j += 2
                        continue
                    j += 1
                    break
                j += 1
            out.append(("s", sql[i:j]))
            i = j
            continue
        if c in '"`[':
            close = "]" if c == "[" else c
            j = i + 1
            buf = []
            while j < n:
                if close == "]":
                    if sql[j] == "]":
                        j += 1
                        break
                    buf.append(sql[j])
                    j += 1
                elif sql[j] == close:
                    if j + 1 < n and sql[j + 1] == close:
                        buf.append(close)
                        j += 2
                        continue
                    j += 1
                    break
                else:
                    buf.append(sql[j])
                    j += 1
            out.append(("i", "".join(buf).lower()))
            i = j
            continue
        if c.isalnum() or c in "_$" or ord(c) >= 128:
            j = i + 1
            while j < n and (
                sql[j].isalnum() or sql[j] in "_$" or ord(sql[j]) >= 128
            ):
                j += 1
            out.append(("i", sql[i:j].lower()))
            i = j
            continue
        matched = False
        for op in ("||", "<>", "!=", "<=", ">=", "->>", "->", "::"):
            if sql.startswith(op, i):
                out.append(("o", op))
                i += len(op)
                matched = True
                break
        if matched:
            continue
        out.append(("o", c))
        i += 1
    return tuple(out)


def _quote_ident(name):
    return '"' + name.replace('"', '""') + '"'


def _normalize_value(value, normalizer):
    if value is None:
        return None
    if isinstance(value, str):
        value = normalizer(value)
        # PRAGMA default values are SQL expressions; tokenize them so
        # whitespace/function spacing differences do not matter.
        return tokens(value)
    return value


def schema_map(conn, exclude_pattern="sqlite_stat%", normalizer=None):
    """Return {name: (kind, tbl_name, canonical_definition)} for a schema."""
    if normalizer is None:
        normalizer = lambda value: value
    rows = conn.execute(
        "select type, name, tbl_name, sql from sqlite_master "
        "where name not like ? order by type, name",
        (exclude_pattern,),
    ).fetchall()
    out = {}
    for kind, name, tbl_name, sql in rows:
        if kind == "table":
            qname = _quote_ident(name)
            cols = [
                (
                    cid,
                    cname,
                    tokens(ctype) if ctype is not None else None,
                    notnull,
                    _normalize_value(dflt, normalizer),
                    pk,
                )
                for cid, cname, ctype, notnull, dflt, pk in conn.execute(
                    f"pragma table_info({qname})"
                ).fetchall()
            ]
            try:
                xcols = [
                    (
                        cid,
                        cname,
                        tokens(ctype) if ctype is not None else None,
                        notnull,
                        _normalize_value(dflt, normalizer),
                        pk,
                        hidden,
                    )
                    for cid, cname, ctype, notnull, dflt, pk, hidden in conn.execute(
                        f"pragma table_xinfo({qname})"
                    ).fetchall()
                ]
            except Exception:
                xcols = None
            table_list = None
            try:
                for row in conn.execute("pragma table_list").fetchall():
                    if row[0] == "main" and row[1] == name:
                        table_list = tuple(row)
                        break
            except Exception:
                pass
            fks = [
                tuple(row)
                for row in conn.execute(
                    f"pragma foreign_key_list({qname})"
                ).fetchall()
            ]
            indexes = []
            for idx in conn.execute(f"pragma index_list({qname})").fetchall():
                idx_name = idx[1]
                xinfo = [
                    tuple(row)
                    for row in conn.execute(
                        f"pragma index_xinfo({_quote_ident(idx_name)})"
                    ).fetchall()
                ]
                indexes.append((tuple(idx), tuple(xinfo)))
            indexes.sort()
            definition = (
                tuple(cols),
                tuple(xcols) if xcols is not None else None,
                table_list,
                tuple(fks),
                tuple(indexes),
            )
        else:
            definition = tokens(normalizer(sql)) if sql is not None else None
        out[name] = (kind, tbl_name, definition)
    return out
