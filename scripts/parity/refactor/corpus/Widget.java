// ABOUTME: Java corpus for dead-code parity.
// ABOUTME: Exercises @Override exclusion and dead methods.

class Widget {
  @Override
  public int hashCode() { return 1; }
  public int unusedHelper() { return 2; }
}
