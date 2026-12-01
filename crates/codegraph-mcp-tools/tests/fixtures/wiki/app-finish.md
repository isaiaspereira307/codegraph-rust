# app-finish

## Overview

Split from app-inner

- **Size**: 4 nodes
- **Cohesion**: 0.3750
- **Dominant Language**: python

## Members

| Name | Kind | File | Lines |
|------|------|------|-------|
| guarded | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 90-94 |
| inner | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 76-77 |
| finish | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 71-72 |
| outer | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 75-79 |

## Execution Flows

- **guarded** (criticality: 0.16, depth: 1)
- **outer** (criticality: 0.13, depth: 2)

## Dependencies

### Outgoing

- `/tmp/cgviz.SVKXpt/python/app/core.py::worker` (1 edge(s))

### Incoming

- `/tmp/cgviz.SVKXpt/python/app/core.py` (4 edge(s))
