# ABOUTME: Entry corpus: import module and attribute call, aliased from-import.
import pkg

from pkg import util
from pkg.util import helper as h

count = util.local_count


def main():
    pkg.Widget().render()
    return h(count)
