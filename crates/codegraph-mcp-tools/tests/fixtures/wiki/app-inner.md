# app-inner

## Overview

Split from app-inner

- **Size**: 5 nodes
- **Cohesion**: 0.3333
- **Dominant Language**: python

## Members

| Name | Kind | File | Lines |
|------|------|------|-------|
| other | Function | /tmp/cgviz.SVKXpt/python/app/util.py | 5-6 |
| test_run | Test | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 14-17 |
| helper | Function | /tmp/cgviz.SVKXpt/python/app/util.py | 1-2 |
| Inner | Class | /tmp/cgviz.SVKXpt/python/app/core.py | 48-50 |
| go | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 49-50 |

## Execution Flows

- **go** (criticality: 0.16, depth: 1)
- **other** (criticality: 0.09, depth: 1)

## Dependencies

### Outgoing

- `Base` (1 edge(s))
- `run` (1 edge(s))
- `/tmp/cgviz.SVKXpt/python/app/core.py::worker` (1 edge(s))

### Incoming

- `/tmp/cgviz.SVKXpt/python/app/core.py` (2 edge(s))
- `/tmp/cgviz.SVKXpt/python/app/util.py` (2 edge(s))
- `/tmp/cgviz.SVKXpt/python/tests/test_core.py` (1 edge(s))
- `run` (1 edge(s))
- `/tmp/cgviz.SVKXpt/python/app/core.py::worker` (1 edge(s))
