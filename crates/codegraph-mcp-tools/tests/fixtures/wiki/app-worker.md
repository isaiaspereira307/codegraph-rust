# app-worker

## Overview

Split from app-inner

- **Size**: 8 nodes
- **Cohesion**: 0.4400
- **Dominant Language**: python

## Members

| Name | Kind | File | Lines |
|------|------|------|-------|
| worker | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 67-68 |
| helper_in_test | Test | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 28-29 |
| TestChild | Class | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 20-29 |
| check_param | Function | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 38-39 |
| TestPlain | Class | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 32-34 |
| aio | Function | /tmp/cgviz.SVKXpt/python/app/core.py | 82-87 |
| test_size | Test | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 24-26 |
| test_it | Test | /tmp/cgviz.SVKXpt/python/tests/test_core.py | 33-34 |

## Execution Flows

- **aio** (criticality: 0.17, depth: 1)
- **outer** (criticality: 0.13, depth: 2)

## Dependencies

### Outgoing

- `fetch` (1 edge(s))
- `ctx` (1 edge(s))
- `/tmp/cgviz.SVKXpt/python/tests/test_core.py::test_run` (1 edge(s))
- `unittest.TestCase` (1 edge(s))
- `/tmp/cgviz.SVKXpt/python/tests/test_core.py::TestChild.setUp` (1 edge(s))
- `assertEqual` (1 edge(s))

### Incoming

- `/tmp/cgviz.SVKXpt/python/tests/test_core.py` (3 edge(s))
- `/tmp/cgviz.SVKXpt/python/app/core.py` (2 edge(s))
- `/tmp/cgviz.SVKXpt/python/app/core.py::inner` (1 edge(s))
- `/tmp/cgviz.SVKXpt/python/tests/test_core.py::test_run` (1 edge(s))
- `assertEqual` (1 edge(s))
