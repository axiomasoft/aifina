// Read-only checks of the historical AiFina plan. Uses Node.js standard modules only.
const suitesDir = "examples/golden-vectors/";
const baseline = {
  sourceCommit: "4651a3d71aab17febffb09021c16721ba236b40c",
  phases: 13, tasks: 89, m1: 65, edges: 111, decisions: 75, closed: 42,
  researchTasks: 17, researchReports: 20, suites: 5, vectors: 23, postings: 51,
  leasePvMinor: "276606843", leaseClosingMinor: "0", lateUsnReferences: 3
};

function documentText(files, path) {
  const value = files.get(path);
  if (typeof value !== "string") throw new Error("Missing file " + path);
  return value;
}

function integer(value, location) {
  if (typeof value === "number" && Number.isSafeInteger(value)) return BigInt(value);
  if (typeof value === "string" && /^-?\d+$/.test(value)) return BigInt(value);
  throw new Error("Expected an exact integer at " + location);
}

function inspectGraph(files) {
  const cards = new Map();
  const phases = new Set();
  for (const [path, content] of files) {
    const m = /^phases\/([^/]+)\/(P(\d+)\.\d+)-[^/]+\.md$/.exec(path);
    if (!m) continue;
    if (cards.has(m[2])) throw new Error("Duplicate task " + m[2]);
    phases.add(m[1]);
    const row = content.split(/\r?\n/).find(line => line.includes("**Concrete Dependencies**"));
    if (!row) throw new Error("Missing dependency field in " + path);
    const field = row.split("|")[2];
    if (field === undefined) throw new Error("Invalid dependency field in " + path);
    cards.set(m[2], new Set(field.match(/\bP\d+\.\d+\b/g) || []));
  }
  const done = new Set();
  const stack = new Set();
  function visit(id) {
    if (!cards.has(id)) throw new Error("Unknown dependency " + id);
    if (stack.has(id)) throw new Error("Cycle via " + [...stack, id].join(" -> "));
    if (done.has(id)) return;
    stack.add(id);
    for (const parent of cards.get(id)) visit(parent);
    stack.delete(id);
    done.add(id);
  }
  for (const id of cards.keys()) visit(id);
  return {
    phases: phases.size, tasks: cards.size,
    m1: [...cards.keys()].filter(id => Number(id.slice(1).split(".")[0]) <= 8).length,
    edges: [...cards.values()].reduce((sum, parents) => sum + parents.size, 0)
  };
}

function inspectExamples(files) {
  const suites = [...files.keys()].filter(path => path.startsWith(suitesDir) && path.endsWith(".json")).sort();
  const vectorsPerFile = {};
  let vectors = 0;
  let postings = 0;
  for (const path of suites) {
    const suite = JSON.parse(documentText(files, path));
    vectorsPerFile[path.slice(suitesDir.length)] = suite.vectors.length;
    vectors += suite.vectors.length;
    for (const vector of suite.vectors) {
      // Protocol vectors and some monetary scenarios have no journal entry.
      if (vector.postings === undefined) continue;
      if (!Array.isArray(vector.postings)) throw new Error("Invalid postings in " + vector.vectorId);
      for (const entry of vector.postings) {
        const where = path + " / " + vector.vectorId + " / " + entry.entrySeq;
        const totals = { DR: 0n, CR: 0n };
        if (!Array.isArray(entry.lines) || !entry.lines.length) throw new Error("No lines at " + where);
        for (const line of entry.lines) {
          if (line.side !== "DR" && line.side !== "CR") throw new Error("Unknown side at " + where);
          totals[line.side] += integer(line.amountMinor, where);
        }
        if (totals.DR !== totals.CR || totals.DR !== integer(entry.totalDebitMinor, where) ||
            totals.CR !== integer(entry.totalCreditMinor, where)) throw new Error("Journal imbalance at " + where);
        postings++;
      }
    }
  }
  return { suites: suites.length, vectors, postings, vectorsPerFile };
}

function inspectLease(files) {
  const suite = JSON.parse(documentText(files, suitesDir + "fsbu25-lease-36m-and-account62-reconciliation.json"));
  const v = suite.vectors.find(row => row.vectorId === "FSBU25-36M-DISCOUNT-001");
  const p = v.leaseContractParameters;
  if (p.paymentTiming !== "END_OF_MONTH" || p.termMonths !== v.schedule36Months.length) {
    throw new Error("Timing or length of lease schedule differs");
  }
  const parts = /^0\.(\d+)$/.exec(p.monthlyDiscountRateDecimal);
  if (!parts) throw new Error("Unexpected monthly discount rate");
  const numerator = BigInt(parts[1]);
  const denominator = 10n ** BigInt(parts[1].length);
  const months = BigInt(p.termMonths);
  const growth = (denominator + numerator) ** months;
  const pvNumerator = integer(p.monthlyNetMinor, v.vectorId) * denominator * (growth - denominator ** months);
  const pvDenominator = numerator * growth;
  const pv = (2n * pvNumerator + pvDenominator) / (2n * pvDenominator);
  if (pv !== integer(p.presentValueOa0Minor, v.vectorId)) throw new Error("Lease PV mismatch");
  return { leasePvMinor: String(pv), leaseClosingMinor: String(v.schedule36Months.at(-1).closingNetLiabilityMinor) };
}

function inspectChronology(files) {
  const spec = documentText(files, "specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md");
  const manifest = /"packId":\s*"ru-federal-2026"[\s\S]*?"version":\s*"([^"]+)"[\s\S]*?"publishedAt":\s*"([^"]+)"/.exec(spec);
  if (!manifest) throw new Error("Federal example manifest not found");
  const suite = JSON.parse(documentText(files, suitesDir + "usn-15pct-3condition-fifo-lattice.json"));
  if (suite.atcpPackRef !== "ru-federal-2026@" + manifest[1]) throw new Error("USN suite refers to a different package");
  const published = manifest[2].slice(0, 10);
  const lateReferences = suite.vectors.flatMap(v => v.legalProvenance.filter(act => act.date > published)
    .map(act => ({ vector: v.vectorId, act: act.number, date: act.date })));
  return { package: suite.atcpPackRef, published, lateUsnReferences: lateReferences.length, lateReferences };
}

export function inspectPlan(files) {
  const paths = [...files.keys()];
  const decisions = documentText(files, "DECISIONS.md").split(/\r?\n/).filter(
    line => line.startsWith("|") && line.includes("Accepted") && /ADR-\d{3}/.test(line));
  const ledger = documentText(files, "AUDIT-CLOSURE-LEDGER.md").split(/\r?\n/).filter(
    line => /^\|\s*\*\*[\x60]L[1-4]-\d{2}[\x60]\*\*\s*\|/.test(line) && line.includes("CLOSED"));
  const observations = {
    ...inspectGraph(files), decisions: decisions.length, closed: ledger.length,
    researchTasks: paths.filter(path => /^research\/\d{2}-[^/]+\.txt$/.test(path)).length,
    researchReports: paths.filter(path => /^research\/output\/[^/]+\.md$/.test(path)).length,
    ...inspectExamples(files), ...inspectLease(files), ...inspectChronology(files)
  };
  const differences = [];
  for (const [key, expected] of Object.entries(baseline)) {
    if (key !== "sourceCommit" && observations[key] !== expected) {
      differences.push({ field: key, historical: expected, observed: observations[key] });
    }
  }
  return { sourceCommit: baseline.sourceCommit, observations, differences };
}

async function runCli() {
  const { readdir, readFile } = await import("node:fs/promises");
  const { join, relative, sep } = await import("node:path");
  const { fileURLToPath } = await import("node:url");
  const root = fileURLToPath(new URL("../", import.meta.url));
  const files = new Map();
  async function visit(dir) {
    for (const item of await readdir(dir, { withFileTypes: true })) {
      const file = join(dir, item.name);
      const path = relative(root, file).split(sep).join("/");
      if (item.isDirectory()) {
        if (path !== "аудит" && path !== "research/output/images") await visit(file);
      } else if (item.isFile() && /\.(md|json|txt)$/.test(path)) {
        files.set(path, await readFile(file, "utf8"));
      }
    }
  }
  await visit(root);
  const result = inspectPlan(files);
  console.log(JSON.stringify(result, null, 2));
  if (result.differences.length) process.exitCode = 1;
}

// A reviewer can also import the pure check in a JavaScript test with an in-memory corpus.
if (typeof process !== "undefined" && process.versions?.node && process.argv[1]) {
  const { pathToFileURL } = await import("node:url");
  if (pathToFileURL(process.argv[1]).href === import.meta.url) {
    try { await runCli(); } catch (error) {
      console.error(error.message);
      process.exitCode = 1;
    }
  }
}
