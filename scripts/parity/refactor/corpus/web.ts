// ABOUTME: TypeScript corpus for dead-code parity.
// ABOUTME: Exercises exported/live and dead functions.

function live(): number { return 1; }
function deadTs(): number { return 2; }
export function entry() { return live(); }
