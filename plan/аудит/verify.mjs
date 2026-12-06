// Read-only structural, mathematical, cryptographic, SQLite runtime, and link checks of the AiFina 2.0 plan.
// Uses Node.js standard modules only (`node "plan/аудит/verify.mjs"`).
import crypto from "node:crypto";
import { DatabaseSync } from "node:sqlite";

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
  opusResolvedRows: 146,
  opusDrResolvedRows: 5,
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
  sqliteStrictParityVerified: true,
  opusMigrationsAndSchemasVerified: true,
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

function expectThrows(fn, substring, label) {
  let threw = false;
  try {
    fn();
  } catch (err) {
    threw = true;
    const msg = String(err?.message || err);
    if (substring && !msg.includes(substring)) {
      throw new Error(`${label}: expected error containing "${substring}", got "${msg}"`);
    }
  }
  if (!threw) {
    throw new Error(`${label}: expected exception (${substring}), but statement succeeded`);
  }
}

const rosterPath = "EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md";

function routingRows(files, path) {
  const rows = new Map();
  for (const line of documentText(files, path).split(/\r?\n/)) {
    const cells = line.split("|").slice(1, -1).map(cell => cell.trim());
    const match = /^`(P\d+\.\d+)`$/.exec(cells[0]);
    if (!match) continue;
    if (cells.length !== 9 || rows.has(match[1])) {
      throw new Error("Invalid or duplicate routing row for " + match[1] + " in " + path);
    }
    rows.set(match[1], cells);
  }
  return rows;
}

function modelIds(field) {
  return [...field.matchAll(/`((?:agy|codex)\/[^`]+)`/g)].map(match => match[1]);
}

function checkCardRoute(id, fields, row) {
  function check(field, column, expected) {
    const actual = modelIds(fields.get(field) || "");
    if (actual.length !== expected.length ||
        actual.some((value, i) => !expected[i].test(value)) ||
        actual.join("|") !== modelIds(row[column]).join("|")) {
      throw new Error(id + ": invalid or inconsistent " + field + " (" + fields.get(field) + " vs " + row[column] + ")");
    }
    return actual;
  }
  check("Context Scout", 3, [/^agy\/gemini-4-hydrogen-low$/]);
  const [writer] = check("Executor", 4, [/^agy\/gemini-4-(?:hydrogen-(?:medium|high)|neon-(?:medium|high|xhigh))$/]);
  const release = id === "P8.7" || id === "P12.6";
  const reviewers = release
    ? [/^codex\/gpt-6\.2-astra \(xhigh\)$/, /^agy\/gemini-4-carbon-medium \(:ro\)$/]
    : [/^(?:codex\/gpt-6\.2-astra \((?:medium|high|xhigh)\)|agy\/gemini-4-carbon-(?:low|medium|high))$/];
  const actualReviewers = check("Independent Reviewer", 5, reviewers);
  const writerFamily = writer.includes("-hydrogen-") ? "hydrogen" : "neon";
  if (actualReviewers.some(r => r.includes("-" + writerFamily + "-"))) {
    throw new Error(id + ": writer and reviewer share a model family");
  }
  return writer;
}

function checkGateScript(content, path, section) {
  const sectionStart = new RegExp("^## " + section + "\\.", "m").exec(content);
  if (!sectionStart) throw new Error("Missing acceptance section in " + path);
  const gate = content.slice(sectionStart.index + sectionStart[0].length).split(/^## /m, 1)[0];
  const blocks = [...gate.matchAll(/^```bash\s*\n([\s\S]*?)^```/gm)];
  if (!blocks.length) throw new Error("Missing Bash acceptance gate in " + path);
  for (const [, commands] of blocks) {
    if (/\bdart\s+--directory(?:=|\s)/.test(commands)) {
      throw new Error(path + ": run dart in the target directory using cd");
    }
    if (/rls_mutation_suite\.dart[^\n]*--expect-killed=(?!14\b)\d+/.test(commands)) {
      throw new Error(path + ": RLS mutation gate must require 14 killed mutants (--expect-killed=14)");
    }
  }
}

function inspectGraph(files) {
  const cards = new Map();
  const phases = new Map();
  const roster = routingRows(files, rosterPath);
  const executorRoutes = {};
  for (const [path, content] of files) {
    const m = /^(phases\/phase-(\d+)-[^/]+)\/(P(\d+)\.\d+)-[^/]+\.md$/.exec(path);
    if (!m) continue;
    const [, dir, phaseNumber, id, cardPhase] = m;
    if (cards.has(id) || Number(phaseNumber) !== Number(cardPhase)) throw new Error("Misplaced or duplicate task " + path);
    checkGateScript(content, path, 5);
    if (!phases.has(dir)) {
      const index = dir + "/PHASE.md";
      checkGateScript(documentText(files, index), index, 4);
      phases.set(dir, routingRows(files, index));
    }
    const phaseRows = phases.get(dir);
    const phaseRow = phaseRows.get(id);
    const row = roster.get(id);
    if (!phaseRow || !row) throw new Error("Missing phase or roster routing row for " + id);
    if (!row[1].endsWith("](" + path + ")") ||
        !phaseRow[1].endsWith("](./" + path.slice(dir.length + 1) + ")")) {
      throw new Error("Wrong routing link for " + id);
    }
    if (phaseRow.slice(2).some((cell, index) => cell !== row[index + 2])) {
      throw new Error("Phase and roster routing rows differ for " + id);
    }
    const fields = new Map();
    const header = content.split(/\r?\n---\r?\n/, 1)[0];
    for (const match of header.matchAll(/^\| \*\*([^*\r\n]+)\*\* \| (.+) \|\r?$/gm)) {
      if (fields.has(match[1])) throw new Error("Duplicate " + match[1] + " in " + path);
      fields.set(match[1], match[2]);
    }
    if (fields.get("Task ID") !== "`" + id + "`") throw new Error("Wrong task ID in " + path);
    const writer = checkCardRoute(id, fields, row);
    executorRoutes[writer] = (executorRoutes[writer] || 0) + 1;
    const field = fields.get("Concrete Dependencies") || "";
    const parents = new Set(field.match(/\bP\d+\.\d+\b/g) || []);
    const rowParents = new Set(row[6].match(/\bP\d+\.\d+\b/g) || []);
    if ((parents.size === 0 && (field !== "`—`" || row[6] !== "`—`")) ||
        parents.size !== rowParents.size || [...parents].some(parent => !rowParents.has(parent))) {
      throw new Error("Invalid or inconsistent dependencies for " + id);
    }
    cards.set(id, parents);
    phaseRows.delete(id);
    roster.delete(id);
  }
  for (const rows of [roster, ...phases.values()]) {
    if (rows.size) throw new Error("Routing rows without matching task cards: " + [...rows.keys()].join(", "));
  }
  for (const family of ["hydrogen", "neon"]) {
    if (!Object.keys(executorRoutes).some(route => route.startsWith("agy/gemini-4-" + family + "-"))) {
      throw new Error("Missing executor assignments for " + family);
    }
  }
  const ancestors = new Map();
  const stack = new Set();
  function visit(id) {
    if (!cards.has(id)) throw new Error("Unknown dependency " + id);
    if (stack.has(id)) throw new Error("Cycle via " + [...stack, id].join(" -> "));
    if (ancestors.has(id)) return ancestors.get(id);
    stack.add(id);
    const required = new Set([id]);
    for (const parent of cards.get(id)) {
      for (const task of visit(parent)) required.add(task);
    }
    stack.delete(id);
    ancestors.set(id, required);
    return required;
  }
  for (const id of cards.keys()) visit(id);
  const m1 = [...cards.keys()].filter(id => Number(id.slice(1).split(".")[0]) <= 8);
  for (const [gate, scope] of [["P8.7", m1], ["P12.6", [...cards.keys()]]]) {
    const required = visit(gate);
    const missing = scope.filter(id => !required.has(id));
    if (missing.length || required.size !== scope.length) {
      throw new Error(gate + ": incomplete or out-of-profile dependency closure; missing " + missing.join(", "));
    }
  }
  const ready = [...cards.keys()].filter(id => !cards.get(id).size).sort();
  if (ready.join(",") !== "P0.1,P0.5,P0.6,P0.7") throw new Error("Unexpected initial queue: " + ready.join(", "));
  return {
    phases: phases.size,
    tasks: cards.size,
    m1: m1.length,
    executorRoutes,
    initialReady: ready,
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

function inspectSqliteStrictParity(files) {
  const sq0004 = documentText(files, "examples/migrations/0004_drift_sqlite_strict_parity_triggers.sql");
  const db = new DatabaseSync(":memory:");
  try {
    db.exec("PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON; PRAGMA foreign_keys = ON;");
    db.exec(sq0004);

    db.exec(`
      INSERT INTO ref_currency VALUES ('cur_rub', 'RUB', '643', 2, 'halfUp', 'halfUp', 1000);
      INSERT INTO core_organization (id, created_at, name, country_jurisdiction_id, functional_currency)
      VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAV', 1000, 'OOO Test', 'RU', 'RUB');
      INSERT INTO ref_direction VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FD1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', NULL, '/d1', 'Dir 1', 'dir1', NULL, NULL, 1, 1000),
        ('01ARZ3NDEKTSV4RRFFQ69G5FD2', '01ARZ3NDEKTSV4RRFFQ69G5FAV', NULL, '/d2', 'Dir 2', 'dir2', NULL, NULL, 1, 1000);
      INSERT INTO party_party VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', 'org', 0, NULL, '/', 'Buyer', 'buyer', NULL, NULL, '{}', 1, 1000);
      INSERT INTO cat_contract VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FP1', 'BUYER', 'D-1', '2026-01-10', NULL, 'RUB', 'RUB', 'NONE', 0, NULL, 1, 1000);
      INSERT INTO fin_account VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FA1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '51',    'RSBU', 1000),
        ('01ARZ3NDEKTSV4RRFFQ69G5FA2', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '62.01', 'RSBU', 1000);
      INSERT INTO fin_account_version VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FV1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FA1', '51',    '{"ru":"Р/с"}', '/51', 'balance', 'active', 1, 0, 0, 'none', 'excluded', '{}', '2026-01-01', NULL, 1000, NULL, NULL, 1000),
        ('01ARZ3NDEKTSV4RRFFQ69G5FV2', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FA2', '62.01', '{"ru":"Покупатели"}', '/62/01', 'balance', 'active_passive', 1, 0, 1, 'none', 'excluded', '{}', '2026-01-01', NULL, 1000, NULL, NULL, 1000);
    `);

    // 1. Reject invalid ISO date '2026-02-29' (OPUS-Z1-12)
    expectThrows(() => {
      db.exec(`
        INSERT INTO cat_contract VALUES
          ('01ARZ3NDEKTSV4RRFFQ69G5FC9', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FP1', 'BUYER', 'D-Bad', '2026-02-29', NULL, 'RUB', 'RUB', 'NONE', 0, NULL, 1, 1000);
      `);
    }, "CHECK constraint failed", "SQLite invalid ISO date check");

    // 2. Post balanced entry + seal (`I1a` passes)
    db.exec(`
      BEGIN;
      PRAGMA defer_foreign_keys = ON;
      INSERT INTO fin_journal_entry VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FE1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE1', 'RSBU', '01ARZ3NDEKTSV4RRFFQ69G5FG1', 'IDENTICAL', 'regular', 'red_negative', NULL, 0, NULL, NULL, NULL, '2026-03-15', '2026-03-15', '2026-03-15', '2026-03', '2026-Q1', '2026-Q1', 'main', 1000, 'u1', 'doc', 'Оплата', 'idem-1', 1, 1, 'h1', 'RUB', 1, '[]', 1000);
      INSERT INTO fin_journal_line VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FN1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE1', 'RSBU', 1, 'debit',  '01ARZ3NDEKTSV4RRFFQ69G5FV1', 'RUB', 12200, 12200, 0, 0, '01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FD1', NULL, NULL, NULL, 0, NULL, 'IDENTICAL', 'pnl_99', NULL, NULL, 0, '{}', 1000),
        ('01ARZ3NDEKTSV4RRFFQ69G5FN2', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE1', 'RSBU', 2, 'credit', '01ARZ3NDEKTSV4RRFFQ69G5FV2', 'RUB', 12200, 12200, 0, 0, '01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FD2', NULL, NULL, NULL, 0, NULL, 'IDENTICAL', 'pnl_99', NULL, NULL, 0, '{}', 1000);
      INSERT INTO fin_entry_seal VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE1', 1000);
      COMMIT;
    `);

    // 3. Partial Red Storno + reject analytic mutation + reject ceiling overflow (OPUS-Z1-05, Z1-07)
    db.exec(`
      BEGIN;
      PRAGMA defer_foreign_keys = ON;
      INSERT INTO fin_journal_entry VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FE2', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE2', 'RSBU', '01ARZ3NDEKTSV4RRFFQ69G5FG2', 'IDENTICAL', 'storno', 'red_negative', 'partial', 1, '01ARZ3NDEKTSV4RRFFQ69G5FE1', NULL, NULL, '2026-03-16', '2026-03-16', '2026-03-16', '2026-03', '2026-Q1', '2026-Q1', 'main', 1100, 'u1', 'doc', 'Частичное сторно', 'idem-2', 2, 1, 'h2', 'RUB', 1, '[]', 1100);
      INSERT INTO fin_journal_line VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FN3', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE2', 'RSBU', 1, 'debit',  '01ARZ3NDEKTSV4RRFFQ69G5FV1', 'RUB', -5000, -5000, 0, 0, '01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FD1', NULL, NULL, NULL, 1, '01ARZ3NDEKTSV4RRFFQ69G5FN1', 'IDENTICAL', 'pnl_99', NULL, NULL, 0, '{}', 1100),
        ('01ARZ3NDEKTSV4RRFFQ69G5FN4', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE2', 'RSBU', 2, 'credit', '01ARZ3NDEKTSV4RRFFQ69G5FV2', 'RUB', -5000, -5000, 0, 0, '01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FD2', NULL, NULL, NULL, 1, '01ARZ3NDEKTSV4RRFFQ69G5FN2', 'IDENTICAL', 'pnl_99', NULL, NULL, 0, '{}', 1100);
      INSERT INTO fin_entry_seal VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE2', 1100);
      COMMIT;
    `);

    expectThrows(() => {
      db.exec(`
        BEGIN;
        PRAGMA defer_foreign_keys = ON;
        INSERT INTO fin_journal_entry VALUES
          ('01ARZ3NDEKTSV4RRFFQ69G5FE3', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE3', 'RSBU', '01ARZ3NDEKTSV4RRFFQ69G5FG3', 'IDENTICAL', 'storno', 'red_negative', 'partial', 1, '01ARZ3NDEKTSV4RRFFQ69G5FE1', NULL, NULL, '2026-03-17', '2026-03-17', '2026-03-17', '2026-03', '2026-Q1', '2026-Q1', 'main', 1200, 'u1', 'doc', 'Подмена аналитики', 'idem-3', 3, 1, 'h3', 'RUB', 1, '[]', 1200);
        INSERT INTO fin_journal_line VALUES
          ('01ARZ3NDEKTSV4RRFFQ69G5FN5', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE3', 'RSBU', 1, 'debit',  '01ARZ3NDEKTSV4RRFFQ69G5FV1', 'RUB', -1000, -1000, 0, 0, '01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FD2', NULL, NULL, NULL, 1, '01ARZ3NDEKTSV4RRFFQ69G5FN1', 'IDENTICAL', 'pnl_99', NULL, NULL, 0, '{}', 1200);
      `);
    }, "I3_STORNO_ANALYTIC_MUTATION", "SQLite I3 analytic mutation guard");
    db.exec("ROLLBACK;");

    expectThrows(() => {
      db.exec(`
        BEGIN;
        PRAGMA defer_foreign_keys = ON;
        INSERT INTO fin_journal_entry VALUES
          ('01ARZ3NDEKTSV4RRFFQ69G5FE4', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE4', 'RSBU', '01ARZ3NDEKTSV4RRFFQ69G5FG4', 'IDENTICAL', 'storno', 'red_negative', 'partial', 1, '01ARZ3NDEKTSV4RRFFQ69G5FE1', NULL, NULL, '2026-03-18', '2026-03-18', '2026-03-18', '2026-03', '2026-Q1', '2026-Q1', 'main', 1300, 'u1', 'doc', 'Переполнение потолка', 'idem-4', 4, 1, 'h4', 'RUB', 1, '[]', 1300);
        INSERT INTO fin_journal_line VALUES
          ('01ARZ3NDEKTSV4RRFFQ69G5FN6', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE4', 'RSBU', 1, 'debit',  '01ARZ3NDEKTSV4RRFFQ69G5FV1', 'RUB', -8000, -8000, 0, 0, '01ARZ3NDEKTSV4RRFFQ69G5FP1', '01ARZ3NDEKTSV4RRFFQ69G5FC1', '01ARZ3NDEKTSV4RRFFQ69G5FD1', NULL, NULL, NULL, 1, '01ARZ3NDEKTSV4RRFFQ69G5FN1', 'IDENTICAL', 'pnl_99', NULL, NULL, 0, '{}', 1300);
      `);
    }, "I3_STORNO_OVERFLOW", "SQLite I3 ceiling overflow guard");
    db.exec("ROLLBACK;");

    // 4. Reject silent column mutation during temporal supersede (OPUS-Z1-11)
    expectThrows(() => {
      db.exec(`
        UPDATE fin_account_version
        SET superseded_by_id = '01ARZ3NDEKTSV4RRFFQ69G5FV9', superseded_at = 2000, fx_reval_mode = 'monetary_spot'
        WHERE id = '01ARZ3NDEKTSV4RRFFQ69G5FV1';
      `);
    }, "ERR_TEMPORAL_UPDATE_FORBIDDEN", "SQLite full-column supersede_only guard");

    // 5. Reject posting into HARD_CLOSED period & reopening BFO_APPROVED_SEALED (OPUS-Z1-08)
    db.exec(`
      UPDATE fin_period_lock SET lock_status = 'HARD_CLOSED', updated_at = 2000
      WHERE org_id = '01ARZ3NDEKTSV4RRFFQ69G5FAV' AND book_code = 'RSBU' AND period_id = '2026-03';
    `);
    expectThrows(() => {
      db.exec(`
        INSERT INTO fin_journal_entry VALUES
          ('01ARZ3NDEKTSV4RRFFQ69G5FE5', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FE5', 'RSBU', '01ARZ3NDEKTSV4RRFFQ69G5FG5', 'IDENTICAL', 'regular', 'red_negative', NULL, 0, NULL, NULL, NULL, '2026-03-20', '2026-03-20', '2026-03-20', '2026-03', '2026-Q1', '2026-Q1', 'main', 2100, 'u1', 'doc', 'В закрытый март', 'idem-5', 5, 1, 'h5', 'RUB', 1, '[]', 2100);
      `);
    }, "ERR_PERIOD_CLOSED", "SQLite fin_period_lock HARD_CLOSED guard");

    // 6. Reject incomplete PII shredding when DEK is still ACTIVE (OPUS-Z1-16)
    db.exec(`
      INSERT INTO pii_vault_subject VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FS1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', NULL, 'CANDIDATE', 'ACTIVE', 'CANDIDATE_30D', '2020-01-01', 0, 0, 1000, NULL, 1000);
      INSERT INTO pii_vault_key VALUES
        ('01ARZ3NDEKTSV4RRFFQ69G5FK1', '01ARZ3NDEKTSV4RRFFQ69G5FAV', '01ARZ3NDEKTSV4RRFFQ69G5FS1', 'OPT_OPERATIONAL_DEK', 1, X'01020304', 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855', 'ACTIVE', 1000, NULL);
    `);
    expectThrows(() => {
      db.exec(`
        UPDATE pii_vault_subject
        SET vault_status = 'CRYPTO_SHREDDED', shredded_at = 3000
        WHERE id = '01ARZ3NDEKTSV4RRFFQ69G5FS1';
      `);
    }, "ERR_SHREDDING_INCOMPLETE", "SQLite PII shredding completeness guard");

    return true;
  } finally {
    db.close();
  }
}

function collectIrUids(node, out = new Set()) {
  if (!node || typeof node !== "object") return out;
  if (Array.isArray(node)) {
    for (const item of node) collectIrUids(item, out);
    return out;
  }
  for (const [k, v] of Object.entries(node)) {
    if (k === "keyLedger") continue;
    if ((k === "irUid" || k === "hookUid") && typeof v === "string") out.add(v);
    collectIrUids(v, out);
  }
  return out;
}

function inspectOpusMigrationsAndSchemas(files) {
  const pg0001 = documentText(files, "examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql");
  const pg0002 = documentText(files, "examples/migrations/0002_ledger_dual_balance_red_storno_and_worm_triggers.sql");
  const pg0003 = documentText(files, "examples/migrations/0003_bitemporal_gist_open_items_and_pii_vault.sql");

  // 1. No duplicate trigger definitions in 0002/0003 (OPUS-Z1-01)
  for (const [name, sql] of [["0002.sql", pg0002], ["0003.sql", pg0003]]) {
    const trgs = [...sql.matchAll(/CREATE\s+(?:CONSTRAINT\s+)?TRIGGER\s+([A-Za-z0-9_]+)/g)].map(m => m[1]);
    if (trgs.length !== new Set(trgs).size) {
      throw new Error("Duplicate trigger name in " + name);
    }
  }

  // 2. Guard role, FOR ALL policies, InitPlan ::TEXT[] cast & IMMUTABLE parse_iso_date
  if (
    !pg0001.includes("CREATE ROLE axioma_ledger_guard") ||
    !pg0001.includes("axg_guard_scope ON %s AS PERMISSIVE FOR ALL TO axioma_ledger_guard") ||
    !pg0001.includes("::TEXT[]") ||
    !pg0001.includes("axioma.parse_iso_date") ||
    !pg0002.includes("fin_storno_ceiling") ||
    !pg0002.includes("fin_period_lock") ||
    !pg0002.includes("fin_journal_corr_pair") ||
    !pg0003.includes("fin_settlement_batch") ||
    !pg0003.includes("pii_vault_retention_hold")
  ) {
    throw new Error("Missing mandatory Round 3 DDL structures in 0001..0003.sql");
  }

  // 3. MCP ToolDescriptor schemaPins & token-boundary forbiddenContextArgName (OPUS-Z5-09..11)
  const mcp = JSON.parse(documentText(files, "examples/schemas/mcp-tool-descriptor.v1.schema.json"));
  const forbiddenRe = new RegExp(mcp.$defs.forbiddenContextArgName.pattern);
  if (
    !forbiddenRe.test("org_id") ||
    !forbiddenRe.test("company_id") ||
    !forbiddenRe.test("on_behalf_of") ||
    !forbiddenRe.test("placement_epoch") ||
    forbiddenRe.test("cost_account") ||
    forbiddenRe.test("accounting_date")
  ) {
    throw new Error("MCP forbiddenContextArgName regex failed boundary check");
  }
  for (const ex of mcp.examples || []) {
    const clone = structuredClone(ex);
    const pin = clone._meta?.["com.axioma/schemaPin"];
    delete clone._meta["com.axioma/schemaPin"];
    const expectedPin = "sha256:" + crypto.createHash("sha256").update(canonicalizeJcs(clone), "utf8").digest("hex");
    if (pin !== expectedPin) throw new Error("MCP schemaPin mismatch on " + ex.name);
  }

  // 4. AxiomaIR v2 bijective keyLedger closure & attestation hash (OPUS-Z5-01..05)
  const ir = JSON.parse(documentText(files, "examples/schemas/axioma-ir-v2.schema.json"));
  for (const ex of ir.examples || []) {
    const astUids = collectIrUids(ex);
    const ledgerUids = new Set(Object.keys(ex.keyLedger.entries));
    if (astUids.size !== ledgerUids.size || [...astUids].some(u => !ledgerUids.has(u))) {
      throw new Error("AxiomaIR keyLedger <-> AST bijection violated in example " + ex.moduleKey);
    }
    const clone = structuredClone(ex);
    const attHash = clone.publishGates?.attestation?.bundleAstSha256;
    delete clone.publishGates.attestation;
    const expectedHash = "sha256:" + crypto.createHash("sha256").update(canonicalizeJcs(clone), "utf8").digest("hex");
    if (attHash !== expectedHash) throw new Error("AxiomaIR bundleAstSha256 mismatch on " + ex.moduleKey);
  }

  // 5. Multi-file XSD mapping & O(N) KsRuleAst (OPUS-Z3-03..04)
  const xsdMap = JSON.parse(documentText(files, "examples/schemas/atcp-v2-xsd-mapping.schema.json"));
  if (
    !Array.isArray(xsdMap.examples?.[0]?.files) ||
    xsdMap.examples[0].files.length < 2 ||
    xsdMap.examples?.[1]?.ksRules?.[0]?.assert?.op !== "for_each_row"
  ) {
    throw new Error("atcp-v2-xsd-mapping examples missing multi-file or for_each_row coverage");
  }

  // 6. 1C BSL Extractor core compilation/runtime invariants (OPUS-Z7-19..21)
  const bsl = documentText(files, "examples/onec-extractor/AiFina_Extractor_Spec_and_BSL_Core.md");
  if (
    bsl.includes("СуммаКонечныйОстаток") ||
    bsl.includes("КодировкаHex") ||
    !bsl.includes("СуммаОстатокДт") ||
    !bsl.includes("СуммаРазвернутыйОстатокДт") ||
    !bsl.includes("ЗапретитьИспользоватьВПроводках") ||
    !bsl.includes("ПолучитьHexСтрокуИзДвоичныхДанных") ||
    !bsl.includes("Функция ЗаписатьМанифестПакета(") ||
    !bsl.includes("Функция ВыгрузитьПланСчетовДонора(")
  ) {
    throw new Error("1C BSL Extractor spec violated Round 3 compilation/Gate invariants");
  }

  return true;
}

// Reference calculation for the RUB wire examples in vector 009.
function finbridgeDigests(envelope) {
  function digest(value) {
    return "sha256:" + crypto.createHash("sha256").update(canonicalizeJcs(value), "utf8").digest("hex");
  }
  const tuple = {};
  for (const key of ["aggregateRef", "environment", "factType", "installationRef", "revision", "sellerRef"]) {
    tuple[key] = envelope[key];
  }
  const { currency, amount } = envelope.money;
  const rub = /^(-?)(0|[1-9]\d*)(?:\.(\d{1,4}))?$/.exec(amount);
  if (currency !== "RUB" || !rub) throw new Error("Expected RUB MoneyWire in FinBridge vector 009");
  const fraction = rub[3] ?? "";
  if (/[1-9]/.test(fraction.slice(2))) throw new Error("Fractional kopeck in FinBridge vector");
  const minorUnits = BigInt(rub[1] + rub[2] + fraction.slice(0, 2).padEnd(2, "0")).toString();
  const settlements = (envelope.settledAdvanceRefs ?? []).map(ref => canonicalizeJcs({
    docNo: ref.docNo, docDate: ref.docDate, settledGrossMinor: ref.settledGrossMinor,
    sourceFactRef: ref.sourceFactRef ?? null
  })).sort();
  const projection = {
    ...tuple,
    buyerPartyRef: envelope.buyerPartyRef,
    billiumLegalDocId: envelope.billiumLegalDocId ?? null,
    contractRef: envelope.contractRef ?? null,
    originalFactRef: envelope.originalFactRef ?? null,
    economicDate: envelope.economicDate,
    settlementChannel: envelope.settlementChannel ?? null,
    revenueRecognitionPolicy: envelope.revenueRecognitionPolicy ?? null,
    servicePeriod: envelope.servicePeriod ?? null,
    money: {currency, minorUnits},
    taxContext: {
      taxabilityClass: envelope.taxContext.taxabilityClass,
      priceIncludesVat: envelope.taxContext.priceIncludesVat
    },
    advancePaymentRefs: [...(envelope.advancePaymentRefs ?? [])].sort(),
    settledAdvanceRefs: settlements.map(text => JSON.parse(text))
  };
  return { ref: digest(tuple), transport: digest(envelope), economic: digest(projection), minorUnits };
}

function checkFinbridgeReplay(vector) {
  const base = vector.envelopeWithoutRootDigest;
  const replay = vector.redeliveredAtCursor99012;
  const conflict = vector.conflictingPayloadSameFactRefAtCursor99013;
  const first = finbridgeDigests(base);
  const second = finbridgeDigests({
    ...base, cursorSeq: replay.cursorSeq, specRevision: replay.specRevision, occurredAt: replay.occurredAt,
    money: {...base.money, amount: replay.moneyAmount}
  });
  const third = finbridgeDigests({
    ...base, cursorSeq: conflict.cursorSeq, money: {...base.money, amount: conflict.mutatedMoneyAmount}
  });
  return first.ref === base.sourceFactRef && first.ref === vector.expectedSourceFactRef &&
    second.ref === first.ref && second.ref === replay.expectedSourceFactRefUnchanged &&
    third.ref === first.ref && third.ref === conflict.expectedSourceFactRefUnchanged &&
    first.transport === vector.expectedEnvelopeDigest &&
    second.transport === replay.expectedNewEnvelopeDigest && third.transport === conflict.expectedValidEnvelopeDigest &&
    new Set([first.transport, second.transport, third.transport]).size === 3 &&
    replay.specRevision !== base.specRevision && replay.cursorSeq !== base.cursorSeq &&
    replay.occurredAt !== base.occurredAt && replay.moneyAmount !== base.money.amount &&
    first.economic === vector.expectedEconomicContentSha256 && first.minorUnits === vector.expectedMinorUnits &&
    second.economic === first.economic && second.economic === replay.expectedEconomicContentSha256Unchanged &&
    third.economic !== first.economic && third.economic === conflict.expectedConflictingEconomicContentSha256 &&
    third.minorUnits === conflict.expectedMinorUnits && BigInt(third.minorUnits) === BigInt(first.minorUnits) + 1n &&
    replay.expectedIngestOutcome === "noopAlreadyApplied" && conflict.expectedIngestOutcome === "quarantinedConflict" &&
    conflict.expectedQuarantineReasonCode === "PAYLOAD_CONFLICT_SAME_FACT_REF";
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
  const finbridgeConflictVectorVerified = checkFinbridgeReplay(v9);

  return {
    zeroPrVrInMigrations,
    acyclicAtcpSchema,
    rustReleaseUnwind,
    axlicEd25519Verified,
    finbridgeConflictVectorVerified,
    sqliteStrictParityVerified: inspectSqliteStrictParity(files),
    opusMigrationsAndSchemasVerified: inspectOpusMigrationsAndSchemas(files)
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
    if (!path.endsWith(".md") || path.startsWith("research/output/") || path.startsWith("аудит-opus/")) continue;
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
  const ledgerText = documentText(files, "AUDIT-CLOSURE-LEDGER.md");
  const ledger = ledgerText
    .split(/\r?\n/)
    .filter(line => /^\|\s*\*\*[\x60]L[1-4]-\d{2}[\x60]\*\*\s*\|/.test(line) && line.includes("CLOSED"));
  const round2 = ledgerText
    .split(/\r?\n/)
    .filter(line => /^\|\s*\*\*[\x60]A2-[^\x60]+[\x60]\*\*\s*\|/.test(line) && line.includes("RESOLVED"));
  const opusRows = ledgerText
    .split(/\r?\n/)
    .filter(line => /^\|\s*\*\*[\x60]OPUS-Z[1-8]-\d{2}[\x60]\*\*\s*\|/.test(line) && line.includes("RESOLVED"));
  const opusUniqueIds = new Set(opusRows.map(line => /OPUS-Z[1-8]-\d{2}/.exec(line)[0]));
  const opusDrRows = ledgerText
    .split(/\r?\n/)
    .filter(line => /^\|\s*\*\*[\x60]DR-[1-5][\x60]\*\*\s*\|/.test(line) && line.includes("RESOLVED"));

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
    opusResolvedRows: opusRows.length === opusUniqueIds.size ? opusUniqueIds.size : -1,
    opusDrResolvedRows: opusDrRows.length,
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
      } else if (item.isFile() && /\.(md|json|txt|sql|toml|h|yaml|mjs|py)$/.test(path)) {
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
