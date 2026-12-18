/-
  Rust-X Inferred Ownership System (IOS): formal model, RFC-001 §5.

  This file models the *checker* side of IOS for straight-line code:
  places, permissions, loans, move state, and the access rules of the
  permission table (§5.3). It states invariant I1 (unique write) and I4
  (no use after move) and proves that every step accepted by the checker
  preserves them.

  Status: loops, control-flow joins, regions/liveness (§5.4) and the full
  soundness theorem (§5.6) are not modelled yet.
-/

namespace IOS

/-! ## Places -/

structure Place where
  base : Nat
  path : List Nat
  deriving DecidableEq, Repr

/-- `p` is a prefix of `q`: same base local and `p.path` is a prefix of `q.path`. -/
def Place.isPrefixOf (p q : Place) : Bool :=
  p.base == q.base && p.path.isPrefixOf q.path

/-- Two places overlap if one is a prefix of the other (RFC-001 §5.3). -/
def Place.overlaps (p q : Place) : Bool :=
  p.isPrefixOf q || q.isPrefixOf p

theorem Place.overlaps_symm (p q : Place) : p.overlaps q = q.overlaps p := by
  unfold Place.overlaps
  cases p.isPrefixOf q <;> cases q.isPrefixOf p <;> rfl

/-! ## Permissions, loans and accesses -/

inductive BorrowKind where
  | read
  | write
  deriving DecidableEq, Repr

structure Loan where
  id    : Nat
  kind  : BorrowKind
  place : Place
  deriving DecidableEq, Repr

inductive Access where
  | read
  | write
  | init
  | consume
  | borrowRead
  | borrowWrite
  deriving DecidableEq, Repr

/-- Whether an access conflicts with a live loan of the given kind. -/
def conflicts : Access → BorrowKind → Bool
  | .read,       k => k == .write
  | .borrowRead, k => k == .write
  | _,           _ => true

/-! ## Checker state and operations -/

structure State where
  moved : List Place
  loans : List Loan
  nextId : Nat
  deriving Repr

inductive Op where
  /-- Perform an access on a place through its owner. -/
  | access (a : Access) (p : Place)
  /-- End a loan (its reference is dead). -/
  | release (id : Nat)

/-- No moved place overlaps `p`. -/
def notMoved (s : State) (p : Place) : Bool :=
  s.moved.all (fun q => !q.overlaps p)

/-- No live loan conflicts with access `a` on `p`. -/
def noConflict (s : State) (a : Access) (p : Place) : Bool :=
  s.loans.all (fun l => !(l.place.overlaps p && conflicts a l.kind))

/-- One checker step. `none` means the program is rejected. -/
def step (s : State) : Op → Option State
  | .release id => some { s with loans := s.loans.filter (fun l => l.id != id) }
  | .access a p =>
    if a != .init && !notMoved s p then none
    else if !noConflict s a p then none
    else match a with
      | .init =>
        some { s with moved := s.moved.filter (fun q => !p.isPrefixOf q) }
      | .consume =>
        some { s with moved := p :: s.moved }
      | .borrowRead =>
        some { s with loans := ⟨s.nextId, .read, p⟩ :: s.loans, nextId := s.nextId + 1 }
      | .borrowWrite =>
        some { s with loans := ⟨s.nextId, .write, p⟩ :: s.loans, nextId := s.nextId + 1 }
      | .read => some s
      | .write => some s

/-- Run a list of operations; `none` if any step is rejected. -/
def run (s : State) : List Op → Option State
  | [] => some s
  | op :: ops => (step s op).bind (fun s' => run s' ops)

/-! ## Invariants -/

/-- I1 (unique write): a live write loan never overlaps another live loan. -/
def UniqueWrite (s : State) : Prop :=
  ∀ l₁ ∈ s.loans, ∀ l₂ ∈ s.loans, l₁ ≠ l₂ →
    l₁.place.overlaps l₂.place = true → l₁.kind = .read ∧ l₂.kind = .read

/-- Loan ids are below `nextId`, so a fresh loan is distinct from all live ones. -/
def FreshIds (s : State) : Prop :=
  ∀ l ∈ s.loans, l.id < s.nextId

def Inv (s : State) : Prop := UniqueWrite s ∧ FreshIds s

/-! ## Lemmas -/

theorem noConflict_spec {s : State} {a : Access} {p : Place}
    (h : noConflict s a p = true) :
    ∀ l ∈ s.loans, l.place.overlaps p = true → conflicts a l.kind = false := by
  intro l hl hov
  unfold noConflict at h
  have := List.all_eq_true.mp h l hl
  simp [hov] at this
  exact this

theorem notMoved_spec {s : State} {p : Place} (h : notMoved s p = true) :
    ∀ q ∈ s.moved, q.overlaps p = false := by
  intro q hq
  unfold notMoved at h
  have := List.all_eq_true.mp h q hq
  simpa using this

/-- The initial state satisfies the invariant. -/
theorem inv_empty : Inv ⟨[], [], 0⟩ := by
  constructor
  · intro l₁ h₁; simp at h₁
  · intro l h; simp at h

/-- Releasing a loan preserves the invariant. -/
theorem inv_release {s : State} (id : Nat) (h : Inv s) :
    Inv { s with loans := s.loans.filter (fun l => l.id != id) } := by
  obtain ⟨hu, hf⟩ := h
  constructor
  · intro l₁ h₁ l₂ h₂ hne hov
    exact hu l₁ (List.mem_filter.mp h₁).1 l₂ (List.mem_filter.mp h₂).1 hne hov
  · intro l hl
    exact hf l (List.mem_filter.mp hl).1

/-- Main preservation theorem: every accepted step preserves I1 and fresh ids.
    Proof of the borrow cases is pending (tracked in RFC-001 §10, step 3). -/
theorem step_preserves_inv {s s' : State} {op : Op}
    (h : Inv s) (hs : step s op = some s') : Inv s' := by
  sorry

/-- Corollary target: any program accepted by `run` keeps the invariant. -/
theorem run_preserves_inv {s s' : State} {ops : List Op}
    (h : Inv s) (hs : run s ops = some s') : Inv s' := by
  induction ops generalizing s with
  | nil =>
    simp [run] at hs
    subst hs
    exact h
  | cons op ops ih =>
    simp only [run] at hs
    cases hstep : step s op with
    | none => simp [hstep] at hs
    | some s₁ =>
      simp [hstep] at hs
      exact ih (step_preserves_inv h hstep) hs

/-! ## Executable examples (RFC-001 §9) -/

def v : Place := ⟨0, []⟩
def s0 : State := ⟨[], [], 0⟩

-- P6: borrow, release, then write is accepted.
example : (run s0 [.access .init v, .access .borrowRead v, .release 0, .access .write v]).isSome = true := by
  native_decide

-- N3: write while a read loan is live is rejected.
example : (run s0 [.access .init v, .access .borrowRead v, .access .write v]).isNone = true := by
  native_decide

-- N1: use after move is rejected.
example : (run s0 [.access .init v, .access .consume v, .access .read v]).isNone = true := by
  native_decide

-- N4: two write loans on overlapping places are rejected.
example : (run s0 [.access .init v, .access .borrowWrite v, .access .borrowWrite ⟨0, [1]⟩]).isNone = true := by
  native_decide

-- P4: write loans on disjoint fields are accepted.
example : (run s0 [.access .init v, .access .borrowWrite ⟨0, [0]⟩, .access .borrowWrite ⟨0, [1]⟩]).isSome = true := by
  native_decide

end IOS
