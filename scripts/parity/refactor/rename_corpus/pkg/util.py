# ABOUTME: Module whose helper is re-exported by the package __init__.
def helper(x):
    return x + 1


local_count = 2


def use():
    return helper(local_count)
