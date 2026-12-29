from __future__ import annotations

from provide.uterm.control.plane.sqlite.schema.v0001_initial import SQL as V0001_SQL
from provide.uterm.control.plane.sqlite.schema.v0002_audit_head import SQL as V0002_SQL
from provide.uterm.control.plane.sqlite.schema.v0003_graphical_targets import SQL as V0003_SQL
from provide.uterm.control.plane.sqlite.schema.v0004_ssh_keys import SQL as V0004_SQL
from provide.uterm.control.plane.sqlite.schema.v0005_resume_holder import SQL as V0005_SQL

__all__ = ["V0001_SQL", "V0002_SQL", "V0003_SQL", "V0004_SQL", "V0005_SQL"]
