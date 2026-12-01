# ABOUTME: Small Python corpus for dead-code/suggest refactor parity.
# ABOUTME: Exercises entry points, decorators, ORM-like inheritance, and dead code.

class Base:
    pass


class User(Base):
    def save(self):
        return 1


def used():
    return 1


def dead_func():
    return 2


@staticmethod
def decorated_static():
    return 3


def main():
    return used()
