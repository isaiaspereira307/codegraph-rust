# ABOUTME: Python rename corpus for rename_preview/apply_refactor parity.
# ABOUTME: Exercises definitions, calls, strings/comments, unicode and f-strings.

"""Top-level helpers used by the rename corpus."""


class Widget:
    """A widget with a method used by main."""

    def render(self):
        return "widget"


def helper(item):
    return item


def used():
    return helper(1)


def caller():
    text = f"calling {used()} today"
    # helper is not a comment edit
    note = "helper inside a string"
    return text, note


def named_arg(helper_count=0):
    return helper_count


def action():
    return caller()


def Οσ():
    return "unicode"
