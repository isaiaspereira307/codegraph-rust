// ABOUTME: TypeScript rename corpus: exported functions, namespace import, barrel re-export.
export function live(): number {
  return 1;
}

export function deadTs(): number {
  return 2;
}

export function entry() {
  return live();
}
