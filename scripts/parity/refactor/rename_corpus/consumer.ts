// ABOUTME: TS consumer: alias import, namespace import, barrel.
import { helper as h, localCount } from "./lib";
import * as barrel from "./index";

const count = barrel.localCount;

export function main(): number {
  const note = "helper inside a string"; // helper is not a comment edit
  void note;
  return h(count + localCount);
}
