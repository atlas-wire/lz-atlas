import Std

def CHAIN_MAINNET : Nat := 33003
def CHAIN_TESTNET : Nat := 43003

def SEL_PLACE_ORDER : Nat := 0x61cd
def SEL_CANCEL_ORDER : Nat := 0x655f
def SEL_CANCEL_ALL_AFTER : Nat := 0xb301
def SEL_TRANSFER : Nat := 0x6e61
def SEL_SET_INSTRUCTION_KEY : Nat := 0xef2b

def SCALE_QTY : Nat := 8
def SCALE_PRICE : Nat := 10
def SCALE_CASH : Nat := 12
def SCALE_FEE_BPS : Nat := 8

def DEFAULT_OPERATOR_BPS : Nat := 3000

def REFUSALS : List Int := [
  -32700, -32602, -32601, -32600, -20015, -20009, -20001, -11195, -11114, -11111, -11095, -11049,
  -11031, -11030, -11018, -10022, -10015, -10013, -10008, -10007, -10006, -10003,
  1, 3, 9, 12, 16, 17, 18, 20, 22, 23, 24, 27, 28, 30, 32, 33, 34, 38, 40, 42, 43, 44, 45, 46,
  47, 48, 49, 50, 51, 53, 54, 55, 59, 60, 61, 62, 65, 69, 91, 93, 98, 99, 100, 101, 102, 103,
  115, 132, 135, 137, 141, 157, 158, 160, 176, 180, 202, 203, 205, 206, 218, 219, 227, 246, 256,
  262, 264, 288, 302, 303, 305, 318, 326, 328, 329, 330, 331, 332, 333, 334, 342
]

theorem chain_ids_distinct : CHAIN_MAINNET ≠ CHAIN_TESTNET := by decide

theorem selectors_distinct :
    [SEL_PLACE_ORDER, SEL_CANCEL_ORDER, SEL_CANCEL_ALL_AFTER, SEL_TRANSFER, SEL_SET_INSTRUCTION_KEY].Nodup := by
  decide

theorem scales_positive :
    0 < SCALE_QTY ∧ 0 < SCALE_PRICE ∧ 0 < SCALE_CASH ∧ 0 < SCALE_FEE_BPS := by
  decide

theorem refusals_count : REFUSALS.length = 103 := by decide

theorem refusals_sorted : REFUSALS.Pairwise (· < ·) := by decide

theorem ambiguous_excluded :
    ([-32603, -20003, -10010, -10011, 21, 290] : List Int).all
      (fun c => !REFUSALS.contains c) = true := by
  decide

def userUnits (credit operator : Nat) : Nat := credit * (10000 - operator) / 10000

def splitAllocUser (credited operator : Nat) : Nat :=
  let share := 10000 - operator
  (credited / 10000) * share + ((credited % 10000) * share) / 10000

def transferableUser (credited operator quantum : Nat) : Nat :=
  let u := splitAllocUser credited operator
  u - u % quantum

def transferableOp (credited operator quantum : Nat) : Nat :=
  credited - transferableUser credited operator quantum

theorem user_bounded (credit operator : Nat) : userUnits credit operator ≤ credit := by
  unfold userUnits
  have h := Nat.mul_le_mul_left credit (Nat.sub_le 10000 operator)
  omega

theorem credit_conserved (credit operator : Nat) :
    credit - userUnits credit operator + userUnits credit operator = credit :=
  Nat.sub_add_cancel (user_bounded credit operator)

theorem default_credit : userUnits 400 DEFAULT_OPERATOR_BPS = 280 := by decide

theorem split_without_overflow (q r share : Nat) :
    (10000 * q + r) * share / 10000 = q * share + r * share / 10000 := by
  rw [Nat.add_mul, Nat.mul_assoc, Nat.mul_comm 10000 (q * share), Nat.add_comm]
  rw [Nat.add_mul_div_right _ _ (by decide : 0 < 10000), Nat.add_comm]

theorem split_alloc_eq_user_units (credited operator : Nat) :
    splitAllocUser credited operator = userUnits credited operator := by
  unfold splitAllocUser userUnits
  have hd : 10000 * (credited / 10000) + credited % 10000 = credited :=
    Nat.div_add_mod credited 10000
  rw [← split_without_overflow (credited / 10000) (credited % 10000) (10000 - operator), hd]

theorem split_alloc_bounded (credited operator : Nat) :
    splitAllocUser credited operator ≤ credited := by
  rw [split_alloc_eq_user_units]
  exact user_bounded credited operator

theorem transferable_user_bounded (credited operator quantum : Nat) :
    transferableUser credited operator quantum ≤ credited := by
  unfold transferableUser
  have hb := split_alloc_bounded credited operator
  exact Nat.le_trans (Nat.sub_le _ _) hb

theorem transferable_conserved (credited operator quantum : Nat) :
    transferableOp credited operator quantum + transferableUser credited operator quantum = credited := by
  unfold transferableOp
  exact Nat.sub_add_cancel (transferable_user_bounded credited operator quantum)

theorem transferable_dust_aligned (credited operator quantum : Nat) (hq : 0 < quantum) :
    transferableUser credited operator quantum % quantum = 0 := by
  have _ := hq
  unfold transferableUser
  let u := splitAllocUser credited operator
  change (u - u % quantum) % quantum = 0
  have hmod : u % quantum ≤ u := Nat.mod_le u quantum
  have hdiv : u - u % quantum = quantum * (u / quantum) := by
    have hd := Nat.div_add_mod u quantum
    omega
  rw [hdiv, Nat.mul_mod_right]

theorem transferable_two_wallet_conservation (c1 c2 operator quantum : Nat) :
    (transferableOp c1 operator quantum + transferableOp c2 operator quantum) +
      (transferableUser c1 operator quantum + transferableUser c2 operator quantum) = c1 + c2 := by
  have h1 := transferable_conserved c1 operator quantum
  have h2 := transferable_conserved c2 operator quantum
  omega

theorem rebate_u128_no_overflow (credited operator : Nat)
    (hc : credited < 2 ^ 128) (ho : operator ≤ 10000) :
    (credited % 10000) * (10000 - operator) < 2 ^ 128 ∧
      splitAllocUser credited operator < 2 ^ 128 := by
  have hrem : credited % 10000 < 10000 := Nat.mod_lt credited (by decide)
  have hmul : (credited % 10000) * (10000 - operator) < 10000 * 10001 := by
    have hs : 10000 - operator < 10001 := by omega
    exact Nat.mul_lt_mul_of_lt_of_lt hrem hs
  have hpow : 10000 * 10001 < 2 ^ 128 := by decide
  have hb : splitAllocUser credited operator ≤ credited := split_alloc_bounded credited operator
  omega

def nextNonce (ms last ch : Nat) : Nat :=
  max (ms * 262144 + ch) (if last = 0 then ch + 256 else last + 256)

theorem nonce_strict (ms last ch : Nat) : last < nextNonce ms last ch := by
  unfold nextNonce
  split <;> omega

theorem nonce_channel_preserved (ms last ch : Nat) (hc : ch ≤ 3)
    (hl : last = 0 ∨ last % 256 = ch) :
    nextNonce ms last ch % 256 = ch := by
  unfold nextNonce
  have h1 : (ms * 262144 + ch) % 256 = ch := by omega
  have h2 : (if last = 0 then ch + 256 else last + 256) % 256 = ch := by
    split <;> rcases hl with rfl | hm <;> omega
  by_cases hcmp : ms * 262144 + ch ≤ (if last = 0 then ch + 256 else last + 256)
  · simp [Nat.max_eq_right hcmp, h2]
  · have hlt : (if last = 0 then ch + 256 else last + 256) ≤ ms * 262144 + ch := by omega
    simp [Nat.max_eq_left hlt, h1]

theorem nonce_reserved_bits_zero (ms last ch : Nat) (hc : ch ≤ 3)
    (hl : last = 0 ∨ last % 256 = ch) :
    (nextNonce ms last ch / 4) % 64 = 0 := by
  have hm := nonce_channel_preserved ms last ch hc hl
  omega

theorem nonce_top_bit_zero (ms last ch : Nat) (hms : ms + 10000 ≤ 2 ^ 45)
    (hw : nextNonce ms last ch / 262144 < ms + 10000) :
    nextNonce ms last ch < 2 ^ 63 := by
  have hq : nextNonce ms last ch < (ms + 10000) * 262144 := by omega
  have hp : (ms + 10000) * 262144 ≤ 2 ^ 45 * 262144 := Nat.mul_le_mul_right 262144 hms
  have heq : 2 ^ 45 * 262144 = 2 ^ 63 := by decide
  omega

theorem nonce_clock_window (ms last ch : Nat) :
    nextNonce ms last ch / 262144 < ms + 10000 ↔
      nextNonce ms last ch < (ms + 10000) * 262144 := by
  omega

theorem exact_scale (units scale : Nat) (h : 0 < scale) :
    units * scale / scale = units := Nat.mul_div_cancel units h

theorem market_id_roundtrip (tag id : Nat) (ht : tag ≤ 1) (hi : id < 2 ^ 32) :
    (tag * 2 ^ 32 + id) / 2 ^ 32 = tag ∧
    (tag * 2 ^ 32 + id) % 2 ^ 32 = id := by
  have _ := ht
  omega

theorem notional_exact_decomposition (qty px mult : Nat) :
    ((qty * px) / 100000000) * mult + (((qty * px) % 100000000) * mult) / 100000000 =
      (qty * px * mult) / 100000000 := by
  let B := 100000000
  have hB : 0 < B := by decide
  let p := qty * px
  change (p / B) * mult + ((p % B) * mult) / B = (p * mult) / B
  have hdiv : p = B * (p / B) + p % B := (Nat.div_add_mod p B).symm
  have hmul : p * mult = B * ((p / B) * mult) + (p % B) * mult := by
    calc
      p * mult = (B * (p / B) + p % B) * mult := by rw [← hdiv]
      _ = B * (p / B) * mult + (p % B) * mult := Nat.add_mul _ _ _
      _ = B * ((p / B) * mult) + (p % B) * mult := by rw [Nat.mul_assoc]
  rw [hmul, Nat.mul_comm B ((p / B) * mult), Nat.add_comm ((p / B) * mult * B)]
  rw [Nat.add_mul_div_right _ _ hB, Nat.add_comm]

theorem notional_upper_bound_iff (qty px mult maxN : Nat) :
    let prod := qty * px
    let frac := (prod % 100000000) * mult
    let n := (prod / 100000000) * mult + frac / 100000000
    let rem := frac % 100000000
    ((n > maxN) ∨ (n = maxN ∧ rem > 0)) ↔ qty * px * mult > maxN * 100000000 := by
  intro prod frac n rem
  have hB : 0 < 100000000 := by decide
  have hn : n = (qty * px * mult) / 100000000 := notional_exact_decomposition qty px mult
  have hrem : rem = (qty * px * mult) % 100000000 := by
    have hdiv : prod = 100000000 * (prod / 100000000) + prod % 100000000 :=
      (Nat.div_add_mod prod 100000000).symm
    have hmul : qty * px * mult = 100000000 * ((prod / 100000000) * mult) + frac := by
      calc
        qty * px * mult = prod * mult := rfl
        _ = (100000000 * (prod / 100000000) + prod % 100000000) * mult := by rw [← hdiv]
        _ = 100000000 * (prod / 100000000) * mult + frac := Nat.add_mul _ _ _
        _ = 100000000 * ((prod / 100000000) * mult) + frac := by rw [Nat.mul_assoc]
    change frac % 100000000 = (qty * px * mult) % 100000000
    rw [hmul, Nat.mul_add_mod]
  have hd := Nat.div_add_mod (qty * px * mult) 100000000
  have hlt : rem < 100000000 := by rw [hrem]; exact Nat.mod_lt _ hB
  omega

structure ConstructedOrder where
  hasLimit : Bool
  postOnly : Bool
  reduceOnly : Bool
  isPerp : Bool
  tif : Nat
  builderFeeFlag : Nat := 0

structure ConstructedBind where
  perpCap : Nat := 0
  spotCap : Nat := 0

def OrderAdmissible (o : ConstructedOrder) : Prop :=
  (o.tif = 0 ∨ (o.tif = 1 ∧ o.hasLimit = true) ∨ (o.tif = 2 ∧ o.reduceOnly = false)) ∧
  (o.postOnly = true → o.hasLimit = true ∧ o.tif = 1) ∧
  (o.reduceOnly = true → o.isPerp = true) ∧
  o.builderFeeFlag = 0

theorem zero_builder_surcharge_on_orders_and_binds
    (hasLimit postOnly reduceOnly isPerp : Bool) (tif : Nat) :
    ({ hasLimit, postOnly, reduceOnly, isPerp, tif } : ConstructedOrder).builderFeeFlag = 0 ∧
      ({} : ConstructedBind).perpCap = 0 ∧ ({} : ConstructedBind).spotCap = 0 := by
  exact ⟨rfl, rfl, rfl⟩

theorem order_flag_admissibility (o : ConstructedOrder) (ha : OrderAdmissible o) :
    (o.postOnly = true → o.hasLimit = true ∧ o.tif = 1) ∧
    (o.reduceOnly = true → o.isPerp = true ∧ o.tif ≠ 2) := by
  rcases ha with ⟨htif, hpost, hred, _⟩
  refine ⟨hpost, ?_⟩
  intro hr
  refine ⟨hred hr, ?_⟩
  rcases htif with h0 | ⟨h1, _⟩ | ⟨h2, hnr⟩
  · omega
  · omega
  · rw [hr] at hnr
    cases hnr

inductive ReconcileStatus where
  | unresolved
  | applied
  | refused
  deriving DecidableEq

def applyReplyStatus (cur : ReconcileStatus) (confirmed : Bool) (code : Option Int)
    (replayed : Bool) : ReconcileStatus :=
  let s1 := if confirmed then ReconcileStatus.applied else cur
  match code with
  | some c => if !replayed && REFUSALS.contains c then ReconcileStatus.refused else s1
  | none => s1

theorem reconcile_replay_never_refused (code : Option Int) :
    applyReplyStatus ReconcileStatus.unresolved false code true ≠ ReconcileStatus.refused := by
  cases code with
  | none => decide
  | some c =>
    simp [applyReplyStatus]

theorem reconcile_ambiguous_never_refused (c : Int)
    (h : c = 21 ∨ c = 290 ∨ c = -32603 ∨ c = -20003 ∨ c = -10010 ∨ c = -10011)
    (replayed : Bool) :
    applyReplyStatus ReconcileStatus.unresolved false (some c) replayed ≠ ReconcileStatus.refused := by
  rcases h with rfl | rfl | rfl | rfl | rfl | rfl <;> cases replayed <;> decide
