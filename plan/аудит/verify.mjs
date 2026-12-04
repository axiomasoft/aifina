// Read-only structural, mathematical, cryptographic, and link checks of the AiFina 2.0 plan.
// Uses Node.js standard modules only (`node "plan/аудит/verify.mjs"`).
import crypto from "node:crypto";

const suitesDir = "examples/golden-vectors/";
const baseline = {
  historicalAuditBaseCommit: "4651a3d71aab17febffb09021c16721ba236b40c",
  phases: 13,
  tasks: 89,
  m1: 65,
  edges: 111,
  decisions: 75,
  closed: 42,
  round2ResolvedRows: 28,
  reviewerSheetAnswered: 32,
  researchTasks: 17,
  researchReports: 20,
  suites: 5,
  vectors: 23,
  postings: 51,
  leasePvMinor: "276606843",
  leaseClosingMinor: "0",
  lateUsnReferences: 0,
  zeroPrVrInMigrations: true,
  acyclicAtcpSchema: true,
  rustReleaseUnwind: true,
  axlicEd25519Verified: 2,
  finbridgeConflictVectorVerified: true,
  brokenRelativeLinks: 0,
  caseCollisions: 0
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

function canonicalizeJcs(v) {
  if (v === null || typeof v === "boolean") return JSON.stringify(v);
  if (typeof v === "number") {
    if (!Number.isFinite(v)) throw new Error("Non-finite number in JCS");
    return Object.is(v, -0) ? "0" : JSON.stringify(v);
  }
  if (typeof v === "string") return JSON.stringify(v);
  if (Array.isArray(v)) return "[" + v.map(canonicalizeJcs).join(",") + "]";
  const keys = Object.keys(v).sort((a, b) => {
    const len = Math.min(a.length, b.length);
    for (let i = 0; i < len; i++) {
      const diff = a.charCodeAt(i) - b.charCodeAt(i);
      if (diff !== 0) return diff;
    }
    return a.length - b.length;
  });
  return "{" + keys.map(k => JSON.stringify(k) + ":" + canonicalizeJcs(v[k])).join(",") + "}";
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
    phases: phases.size,
    tasks: cards.size,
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
        if (
          totals.DR !== totals.CR ||
          totals.DR !== integer(entry.totalDebitMinor, where) ||
          totals.CR !== integer(entry.totalCreditMinor, where)
        ) {
          throw new Error("Journal imbalance at " + where);
        }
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
  return {
    leasePvMinor: String(pv),
    leaseClosingMinor: String(v.schedule36Months.at(-1).closingNetLiabilityMinor)
  };
}

function inspectChronology(files) {
  const atcpSchema = JSON.parse(documentText(files, "examples/schemas/atcp-v2-manifest.schema.json"));
  const fedEx = atcpSchema.examples.find(ex => ex.packId === "ru-federal-2026");
  if (!fedEx) throw new Error("Federal example manifest not found in atcp-v2-manifest.schema.json");
  const suite = JSON.parse(documentText(files, suitesDir + "usn-15pct-3condition-fifo-lattice.json"));
  if (suite.atcpPackRef !== "ru-federal-2026@" + fedEx.version) {
    throw new Error("USN suite refers to a different package");
  }
  const published = fedEx.publishedAt.slice(0, 10);
  const lateReferences = suite.vectors.flatMap(v =>
    v.legalProvenance
      .filter(act => act.date > published)
      .map(act => ({ vector: v.vectorId, act: act.number, date: act.date }))
  );
  return { package: suite.atcpPackRef, published, lateUsnReferences: lateReferences.length, lateReferences };
}

function inspectRemediationInvariants(files) {
  const pg0002 = documentText(files, "examples/migrations/0002_ledger_dual_balance_red_storno_and_worm_triggers.sql");
  const sq0004 = documentText(files, "examples/migrations/0004_drift_sqlite_strict_parity_triggers.sql");
  const zeroPrVrInMigrations =
    !/\b(pr_amount_minor|vr_amount_minor)\b/.test(pg0002) &&
    !/\b(pr_amount_minor|vr_amount_minor)\b/.test(sq0004) &&
    /\btax_diff_code\b/.test(pg0002) &&
    /\btax_diff_code\b/.test(sq0004);

  const atcpRaw = documentText(files, "examples/schemas/atcp-v2-manifest.schema.json");
  const atcp = JSON.parse(atcpRaw);
  const acyclicAtcpSchema =
    !atcpRaw.includes("tufRoleDigests") &&
    !atcpRaw.includes("TUF_METADATA") &&
    Boolean(atcp.properties?.parentBaseVersionRange) &&
    Boolean(atcp.properties?.revocationAdvisory);

  const cargo = documentText(files, "examples/rust/Cargo.workspace.toml");
  const ffi = documentText(files, "examples/rust/aifina_rs_ffi.h");
  const rustReleaseUnwind =
    /panic\s*=\s*"unwind"/.test(cargo) &&
    !/features\s*=\s*\["ipc",\s*"compute"\]/.test(cargo) &&
    ffi.includes("aifina_rs_xlsx_begin") &&
    ffi.includes("aifina_rs_validate_xml_xsd") &&
    !ffi.includes("aifina_rs_validate_xsd_and_ks");

  const axlic = JSON.parse(documentText(files, "examples/schemas/axioma-entitlement-envelope.v1.schema.json"));
  const pubMatch = /ed25519_test_public_key_base64=([A-Za-z0-9+/=]+)/.exec(axlic.$comment || "");
  if (!pubMatch) throw new Error("Missing ed25519_test_public_key_base64 in .axlic schema");
  const spkiPrefix = Buffer.from("302a300506032b6570032100", "hex");
  const pubKey = crypto.createPublicKey({
    key: Buffer.concat([spkiPrefix, Buffer.from(pubMatch[1], "base64")]),
    format: "der",
    type: "spki"
  });
  let axlicEd25519Verified = 0;
  for (const ex of axlic.examples || []) {
    if (typeof ex.payload?.envelopeSeq !== "number") throw new Error("Missing envelopeSeq in .axlic example");
    if (typeof ex.payload?.planeCTariffler?.tarifflerPolicyEpoch !== "number") {
      throw new Error("Missing tarifflerPolicyEpoch in .axlic example");
    }
    const ok = crypto.verify(
      null,
      Buffer.from(canonicalizeJcs(ex.payload), "utf8"),
      pubKey,
      Buffer.from(ex.signatureEd25519, "base64")
    );
    if (!ok) throw new Error("Ed25519 signature verification failed for " + ex.payload.envelopeId);
    axlicEd25519Verified++;
  }

  const jcsSuite = JSON.parse(documentText(files, suitesDir + "rfc8785-jcs-and-source-fact-ref-vectors.json"));
  const v9 = jcsSuite.vectors.find(v => v.vectorId === "JCS-FINBRIDGE-SOURCE-FACT-REF-009");
  const econObj = structuredClone(v9.envelopeWithoutRootDigest);
  delete econObj.cursorSeq;
  const computedEcon =
    "sha256:" + crypto.createHash("sha256").update(canonicalizeJcs(econObj), "utf8").digest("hex");
  const finbridgeConflictVectorVerified =
    computedEcon === v9.expectedEconomicContentSha256 &&
    v9.conflictingPayloadSameFactRefAtCursor99013?.expectedIngestOutcome === "quarantinedConflict";

  return {
    zeroPrVrInMigrations,
    acyclicAtcpSchema,
    rustReleaseUnwind,
    axlicEd25519Verified,
    finbridgeConflictVectorVerified
  };
}

function inspectLinksAndCollisions(allFiles) {
  const lowerMap = new Map();
  for (const p of allFiles.keys()) {
    const k = p.toLowerCase();
    lowerMap.set(k, (lowerMap.get(k) || 0) + 1);
  }
  const caseCollisions = [...lowerMap.values()].filter(c => c > 1).length;

  let brokenRelativeLinks = 0;
  const brokenDetails = [];
  for (const [path, text] of allFiles) {
    if (!path.endsWith(".md") || path.startsWith("research/output/")) continue;
    const withoutCode = text.replace(/```[\s\S]*?```/g, "").replace(/`[^`\r\n]*`/g, "CODE");
    const linkRe = /(?<!!)\[(?:[^\[\]\x60\r\n])+\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g;
    let m;
    while ((m = linkRe.exec(withoutCode)) !== null) {
      const rawTarget = m[1];
      if (
        rawTarget.startsWith("http://") ||
        rawTarget.startsWith("https://") ||
        rawTarget.startsWith("mailto:") ||
        rawTarget.startsWith("#") ||
        rawTarget.startsWith("file://")
      ) {
        continue;
      }
      const clean = decodeURIComponent(rawTarget.split("#")[0].split("?")[0]);
      if (!clean) continue;
      const baseParts = path.split("/").slice(0, -1);
      let escapedPlan = false;
      for (const seg of clean.split("/")) {
        if (!seg || seg === ".") continue;
        if (seg === "..") {
          if (baseParts.length === 0) {
            escapedPlan = true;
            break;
          }
          baseParts.pop();
        } else {
          baseParts.push(seg);
        }
      }
      if (!escapedPlan) {
        const resolved = baseParts.join("/");
        const existsFile = allFiles.has(resolved);
        const existsDir = [...allFiles.keys()].some(k => k.startsWith(resolved.replace(/\/$/, "") + "/"));
        if (!existsFile && !existsDir) {
          brokenRelativeLinks++;
          brokenDetails.push({ from: path, target: rawTarget, resolved });
        }
      }
    }
  }
  return { caseCollisions, brokenRelativeLinks, brokenDetails };
}

export function inspectPlan(files, auditFiles = new Map()) {
  const paths = [...files.keys()];
  const decisions = documentText(files, "DECISIONS.md")
    .split(/\r?\n/)
    .filter(line => line.startsWith("|") && line.includes("Accepted") && /ADR-\d{3}/.test(line));
  const ledger = documentText(files, "AUDIT-CLOSURE-LEDGER.md")
    .split(/\r?\n/)
    .filter(line => /^\|\s*\*\*[\x60]L[1-4]-\d{2}[\x60]\*\*\s*\|/.test(line) && line.includes("CLOSED"));
  const round2 = documentText(files, "AUDIT-CLOSURE-LEDGER.md")
    .split(/\r?\n/)
    .filter(line => /^\|\s*\*\*[\x60]A2-[^\x60]+[\x60]\*\*\s*\|/.test(line) && line.includes("RESOLVED"));

  const reviewerText = auditFiles.get("аудит/ЗАДАНИЕ-РЕЦЕНЗЕНТУ.md") || "";
  const reviewerAnswered = reviewerText
    .split(/\r?\n/)
    .filter(line => {
      if (!/^\| (?:1[0-2]?[ab]|[2-9][abc]|W[1-4]|E[1-5]) · /.test(line)) return false;
      const cols = line.split("|").map(s => s.trim());
      return Boolean(cols[2] && cols[3] && cols[4]);
    });

  const combined = new Map([...files, ...auditFiles]);
  const observations = {
    ...inspectGraph(files),
    decisions: decisions.length,
    closed: ledger.length,
    round2ResolvedRows: round2.length,
    reviewerSheetAnswered: reviewerAnswered.length,
    researchTasks: paths.filter(path => /^research\/\d{2}-[^/]+\.txt$/.test(path)).length,
    researchReports: paths.filter(path => /^research\/output\/[^/]+\.md$/.test(path)).length,
    ...inspectExamples(files),
    ...inspectLease(files),
    ...inspectChronology(files),
    ...inspectRemediationInvariants(files),
    ...inspectLinksAndCollisions(combined)
  };

  const differences = [];
  for (const [key, expected] of Object.entries(baseline)) {
    if (key !== "historicalAuditBaseCommit" && observations[key] !== expected) {
      differences.push({ field: key, expected, observed: observations[key] });
    }
  }
  return { historicalAuditBaseCommit: baseline.historicalAuditBaseCommit, observations, differences };
}

async function runCli() {
  const { readdir, readFile } = await import("node:fs/promises");
  const { join, relative, sep } = await import("node:path");
  const { fileURLToPath } = await import("node:url");
  const root = fileURLToPath(new URL("../", import.meta.url));
  const files = new Map();
  const auditFiles = new Map();
  async function visit(dir) {
    for (const item of await readdir(dir, { withFileTypes: true })) {
      const file = join(dir, item.name);
      const path = relative(root, file).split(sep).join("/");
      if (item.isDirectory()) {
        if (path !== "research/output/images") await visit(file);
      } else if (item.isFile() && /\.(md|json|txt|sql|toml|h|yaml|mjs)$/.test(path)) {
        const text = await readFile(file, "utf8");
        if (path.startsWith("аудит/")) {
          auditFiles.set(path, text);
        } else {
          files.set(path, text);
        }
      }
    }
  }
  await visit(root);
  const result = inspectPlan(files, auditFiles);
  console.log(JSON.stringify(result, null, 2));
  if (result.differences.length) process.exitCode = 1;
}

if (typeof process !== "undefined" && process.versions?.node && process.argv[1]) {
  const { pathToFileURL } = await import("node:url");
  if (pathToFileURL(process.argv[1]).href === import.meta.url) {
    try {
      await runCli();
    } catch (error) {
      console.error(error.message);
      process.exitCode = 1;
    }
  }
}
