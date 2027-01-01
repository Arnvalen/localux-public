/-!
# La file de commandes de Localux : preuves vérifiées par Lean 4

Énoncés en français et hypothèses : `docs/THEORIE-FILE.md`. Aucune bibliothèque, aucun axiome
ajouté, aucun `sorry`. Vérifier : `lean -DwarningAsError=true docs/preuve/File.lean`.
-/

namespace Localux

/-! ## 1. Le registre -/

/-- Ensemble d'attributs : marche, luminosité, couleur (un bit chacun). -/
abbrev Portee := BitVec 3

/-- `a` est contenu dans `b`. -/
def dans (a b : Portee) : Bool := a &&& ~~~b == 0#3

/-- Une demande : ce qu'elle écrit sur la lampe, et ce sur quoi elle annule les plus anciennes. -/
structure Demande where
  ecrit : Portee
  annule : Portee
  agit : ecrit ≠ 0#3
  inclus : dans ecrit annule = true

/-- Retire d'une liste (récente d'abord) les demandes dont tout l'effet est annulé par `deja` et par
les demandes gardées plus récentes. C'est `replaced_by`, dans `commands.rs`. -/
def garder (deja : Portee) : List Demande → List Demande
  | [] => []
  | d :: reste =>
    if dans d.ecrit deja then garder deja reste
    else d :: garder (deja ||| d.annule) reste

/-- Le registre après l'admission, une à une, des demandes de la liste (récente d'abord). -/
def registre : List Demande → List Demande
  | [] => []
  | d :: l => d :: garder d.annule (registre l)

/-- Ce qu'un groupe de demandes annule. -/
def annulees : List Demande → Portee
  | [] => 0#3
  | d :: r => d.annule ||| annulees r

def taille (p : Portee) : Nat := (p[0].toNat) + (p[1].toNat) + (p[2].toNat)

theorem taille_croit : ∀ p e a : Portee, dans e a = true → dans e p = false →
    taille p + 1 ≤ taille (p ||| a) := by decide
theorem taille_max : ∀ p : Portee, taille p ≤ 3 := by decide
theorem agit_pas_vide : ∀ e : Portee, e ≠ 0#3 → dans e 0#3 = false := by decide
theorem ou_assoc : ∀ a b c : Portee, a ||| b ||| c = a ||| (b ||| c) := by decide
theorem ou_zero : ∀ a : Portee, a ||| 0#3 = a := by decide
theorem zero_ou : ∀ a : Portee, 0#3 ||| a = a := by decide

theorem garder_borne (l : List Demande) : ∀ p, (garder p l).length + taille p ≤ 3 := by
  induction l with
  | nil => intro p; simpa [garder] using taille_max p
  | cons d r ih =>
    intro p
    unfold garder
    split
    · exact ih p
    · rename_i h
      have h1 := ih (p ||| d.annule)
      have h2 := taille_croit p d.ecrit d.annule d.inclus (by simpa using h)
      simp only [List.length_cons]
      omega

/-- Une demande admise entre toujours au registre. -/
theorem registre_est_trie (l : List Demande) : ∃ m, registre l = garder 0#3 m := by
  cases l with
  | nil => exact ⟨[], rfl⟩
  | cons d l =>
    refine ⟨d :: registre l, ?_⟩
    simp only [registre, garder, agit_pas_vide _ d.agit, zero_ou, Bool.false_eq_true, ite_false]

/-- **T1.** Quel que soit le nombre de demandes reçues, aucune n'est refusée et il en attend au plus
trois. -/
theorem T1_registre_borne (d : Demande) (l : List Demande) :
    (registre (d :: l)).head? = some d ∧ (registre (d :: l)).length ≤ 3 := by
  refine ⟨rfl, ?_⟩
  obtain ⟨m, h⟩ := registre_est_trie (d :: l)
  rw [h]
  have := garder_borne m 0#3
  omega

theorem bit_dans : ∀ (i : Fin 3) (e p : Portee), e[i] = true → p[i] = false → dans e p = false := by
  decide
theorem bit_ou : ∀ (i : Fin 3) (p a : Portee), p[i] = false → a[i] = false → (p ||| a)[i] = false := by
  decide
theorem bit_inclus : ∀ (i : Fin 3) (e a : Portee), dans e a = true → a[i] = false → e[i] = false := by
  decide

/-- Dernière demande à revendiquer l'attribut `i`, et dernière à l'écrire. -/
def revendique (i : Fin 3) (l : List Demande) : Option Demande := l.find? (fun d => d.annule[i])
def auteur (i : Fin 3) (l : List Demande) : Option Demande := l.find? (fun d => d.ecrit[i])

theorem revendique_garder (i : Fin 3) (l : List Demande) (d : Demande) : ∀ p : Portee,
    p[i] = false → revendique i l = some d → d.ecrit[i] = true →
    revendique i (garder p l) = some d := by
  unfold revendique
  induction l with
  | nil => intro p _ h; simp at h
  | cons x xs ih =>
    intro p hp h hd
    cases ha : x.annule[i] with
    | true =>
      have hx := h
      rw [List.find?_cons_of_pos (by simpa using ha)] at hx
      cases hx
      simp only [garder, bit_dans i _ p hd hp, Bool.false_eq_true, ite_false]
      exact List.find?_cons_of_pos (by simpa using ha)
    | false =>
      rw [List.find?_cons_of_neg (by simpa using ha)] at h
      simp only [garder]
      split
      · exact ih p hp h hd
      · rw [List.find?_cons_of_neg (by simpa using ha)]
        exact ih _ (bit_ou i _ _ hp ha) h hd

theorem auteur_si_revendique (i : Fin 3) (l : List Demande) (d : Demande)
    (h : revendique i l = some d) (hd : d.ecrit[i] = true) : auteur i l = some d := by
  unfold revendique at h; unfold auteur
  induction l with
  | nil => simp at h
  | cons x xs ih =>
    cases ha : x.annule[i] with
    | true =>
      rw [List.find?_cons_of_pos (by simpa using ha)] at h
      cases h
      exact List.find?_cons_of_pos (by simpa using hd)
    | false =>
      rw [List.find?_cons_of_neg (by simpa using ha)] at h
      have he := bit_inclus i _ _ x.inclus ha
      rw [List.find?_cons_of_neg (by simpa using he)]
      exact ih h

/-- **T2.** Pour chaque attribut, si la dernière demande qui le revendique l'écrit, c'est elle qui
le fixe aussi après l'envoi du seul registre : les envois supprimés ne changent pas le résultat. Seule
exception, voulue : une extinction revendique la luminosité et la couleur sans les écrire, donc les
réglages antérieurs encore en attente sont oubliés. -/
theorem T2_meme_etat_final (i : Fin 3) (l : List Demande) (d : Demande)
    (h : revendique i l = some d) (hd : d.ecrit[i] = true) :
    revendique i (registre l) = some d ∧ auteur i (registre l) = some d ∧ auteur i l = some d := by
  have garde : revendique i (registre l) = some d := by
    induction l with
    | nil => simp [revendique] at h
    | cons x xs ih =>
      unfold revendique at h
      cases ha : x.annule[i] with
      | true =>
        rw [List.find?_cons_of_pos (by simpa using ha)] at h
        cases h
        exact List.find?_cons_of_pos (by simpa using ha)
      | false =>
        rw [List.find?_cons_of_neg (by simpa using ha)] at h
        have := revendique_garder i _ d x.annule ha (ih h) hd
        unfold revendique at this ⊢
        unfold registre
        rw [List.find?_cons_of_neg (by simpa using ha)]
        exact this
  exact ⟨garde, auteur_si_revendique i _ d garde hd, auteur_si_revendique i _ d h hd⟩

/-- **T6.** Aucun envoi n'est superflu : chaque demande du registre écrit un attribut qu'aucune
demande plus récente du registre n'annule. L'omettre laisserait à cet attribut un auteur périmé. -/
theorem T6_aucun_envoi_superflu (l avant apres : List Demande) (d : Demande)
    (h : registre l = avant ++ d :: apres) :
    ∃ i : Fin 3, d.ecrit[i] = true ∧ (annulees avant)[i] = false := by
  have general : ∀ (l avant : List Demande) (p : Portee), garder p l = avant ++ d :: apres →
      dans d.ecrit (p ||| annulees avant) = false := by
    intro l
    induction l with
    | nil => intro avant p h; simp [garder] at h
    | cons x xs ih =>
      intro avant p h
      simp only [garder] at h
      split at h
      · exact ih avant p h
      · rename_i hx
        cases avant with
        | nil =>
          simp only [List.nil_append, List.cons.injEq] at h
          simp only [annulees, ou_zero]
          rw [← h.1]; simpa using hx
        | cons y ys =>
          simp only [List.cons_append, List.cons.injEq] at h
          have := ih ys (p ||| x.annule) h.2
          simpa [annulees, ← h.1, ou_assoc] using this
  obtain ⟨m, hm⟩ := registre_est_trie l
  have h1 := general m avant 0#3 (by rw [← hm]; exact h)
  rw [zero_ou] at h1
  have bit : ∀ e p : Portee, dans e p = false → ∃ i : Fin 3, e[i] = true ∧ p[i] = false := by decide
  exact bit _ _ h1

/-! ## 2. Les messages en retard

Un attribut d'une lampe. Les commandes qui l'écrivent sont numérotées ; une seule est en vol. Une
commande abandonnée sans accusé peut encore atteindre la lampe pendant `D`, un nombre quelconque de
fois. Le service peut s'arrêter brutalement ; il perd alors sa mémoire (`doutes`). -/

structure Etat where
  t : Nat := 0
  /-- Numéro de la dernière commande exécutée par la lampe. -/
  lampe : Nat := 0
  /-- Dernière commande envoyée, et instant de son dernier départ. -/
  envoye : Nat := 0
  depart : Nat := 0
  enVol : Bool := false
  /-- Exécutée par la lampe depuis ce départ. -/
  recu : Bool := false
  accuse : Bool := false
  /-- Copies abandonnées encore dans le réseau : (numéro, instant de disparition). -/
  reseau : List (Nat × Nat) := []
  /-- Ce que le service en sait. -/
  doutes : List (Nat × Nat) := []
  /-- Instant de l'arrêt brutal, si le service est arrêté. -/
  panne : Option Nat := none

/-- Aucun message abandonné d'une autre commande n'a pu arriver après le dernier départ. -/
def SansRisque (e : Etat) : Prop := ∀ x ∈ e.doutes, x.1 = e.envoye ∨ x.2 ≤ e.depart

/-- Ce qui peut arriver, dans n'importe quel ordre. -/
inductive Pas (D : Nat) : Etat → Etat → Prop
  | temps (e) : Pas D e { e with t := e.t + 1 }
  | envoyer (e) (n : Nat) : e.enVol = false → e.panne = none →
      Pas D e { e with envoye := n, depart := e.t, enVol := true, recu := false, accuse := false }
  /-- Nouvel essai, ou répétition de clôture. -/
  | renvoyer (e) : e.enVol = false → e.panne = none →
      Pas D e { e with depart := e.t, enVol := true, recu := false, accuse := false }
  | recevoir (e) : e.enVol = true → Pas D e { e with lampe := e.envoye, recu := true }
  | accuser (e) : e.enVol = true → e.recu = true → e.panne = none →
      Pas D e { e with enVol := false, accuse := true }
  | abandonner (e) : e.enVol = true → e.panne = none →
      Pas D e { e with enVol := false, recu := false,
                       reseau := (e.envoye, e.t + D) :: e.reseau,
                       doutes := (e.envoye, e.t + D) :: e.doutes }
  | retard (e) (x : Nat × Nat) : x ∈ e.reseau → e.t < x.2 → Pas D e { e with lampe := x.1 }
  /-- Arrêt brutal (H5 : pas pendant qu'une commande accusée attend sa répétition). -/
  | arret (e) : e.panne = none → (e.accuse = true → SansRisque e) →
      Pas D e { e with enVol := false, recu := false, panne := some e.t, doutes := [],
                       reseau := if e.enVol then (e.envoye, e.t + D) :: e.reseau else e.reseau }
  /-- Redémarrage, au moins `D` après l'arrêt (`RestartSec`). -/
  | reprise (e) (t0 : Nat) : e.panne = some t0 → t0 + D ≤ e.t → Pas D e { e with panne := none }

inductive Accessible (D : Nat) : Etat → Prop
  | debut : Accessible D {}
  | pas {e e'} : Accessible D e → Pas D e e' → Accessible D e'

structure Invariant (D : Nat) (e : Etat) : Prop where
  passe : e.depart ≤ e.t
  vie : ∀ x ∈ e.reseau, x.2 ≤ e.t + D
  connus : e.panne = none → ∀ x ∈ e.reseau, x ∈ e.doutes ∨ x.2 ≤ e.t
  arrete : ∀ t0, e.panne = some t0 → ∀ x ∈ e.reseau, x.2 ≤ t0 + D
  exclusif : e.accuse = true → e.enVol = false
  /-- Tant que le dernier départ compte encore, les copies d'autres commandes sont connues ou
  mortes avant lui. -/
  suivis : (e.enVol = true ∨ e.accuse = true) →
    ∀ x ∈ e.reseau, x.1 ≠ e.envoye → x ∈ e.doutes ∨ x.2 ≤ e.depart
  recuVol : e.recu = true → e.enVol = true ∨ e.accuse = true
  juste : (e.recu = true ∨ e.accuse = true) →
    (∀ x ∈ e.reseau, x.1 ≠ e.envoye → x.2 ≤ e.depart) → e.lampe = e.envoye

theorem invariant_initial (D : Nat) : Invariant D {} := by
  constructor <;> simp

theorem invariant_pas {D : Nat} {e e' : Etat} (h : Invariant D e) (p : Pas D e e') :
    Invariant D e' := by
  obtain ⟨h1, h2, h3, h4, h5, h6, h7, h8⟩ := h
  cases p with
  | temps =>
    exact ⟨by simp; omega, fun x hx => by have := h2 x hx; simp; omega,
      fun hp x hx => (h3 hp x hx).imp id (by simp; omega), h4, h5, h6, h7, h8⟩
  | envoyer n hv hp =>
    exact ⟨Nat.le_refl _, h2, h3, h4, by simp, fun _ x hx _ => h3 hp x hx, by simp, by simp⟩
  | renvoyer hv hp =>
    exact ⟨Nat.le_refl _, h2, h3, h4, by simp, fun _ x hx _ => h3 hp x hx, by simp, by simp⟩
  | recevoir hv => exact ⟨h1, h2, h3, h4, h5, h6, fun _ => Or.inl hv, fun _ _ => rfl⟩
  | accuser hv hr hp =>
    exact ⟨h1, h2, h3, h4, by simp, fun _ => h6 (Or.inl hv), fun _ => Or.inr rfl,
      fun _ => h8 (Or.inl hr)⟩
  | abandonner hv hp =>
    have ha : e.accuse = false := by
      cases h : e.accuse with
      | false => rfl
      | true => have := h5 h; simp [hv] at this
    refine ⟨h1, ?_, ?_, ?_, by simp, ?_, by simp, ?_⟩
    · intro x hx
      rcases List.mem_cons.mp hx with rfl | hx
      · exact Nat.le_refl _
      · exact h2 x hx
    · intro _ x hx
      rcases List.mem_cons.mp hx with rfl | hx
      · exact Or.inl (List.mem_cons_self ..)
      · exact (h3 hp x hx).imp (List.mem_cons_of_mem _) id
    · intro t0 ht; simp [hp] at ht
    · simp [ha]
    · simp [ha]
  | retard x hx ht =>
    refine ⟨h1, h2, h3, h4, h5, h6, h7, fun hr hs => ?_⟩
    by_cases hn : x.1 = e.envoye
    · exact hn
    · have : x.2 ≤ e.depart := hs x hx hn
      omega
  | arret hp hs =>
    refine ⟨h1, ?_, by simp, ?_, by simp, ?_, by simp, ?_⟩
    · intro x hx
      simp only at hx
      split at hx
      · rcases List.mem_cons.mp hx with rfl | hx
        · exact Nat.le_refl _
        · exact h2 x hx
      · exact h2 x hx
    · intro t0 ht x hx
      simp only [Option.some.injEq] at ht
      subst ht
      simp only at hx
      split at hx
      · rcases List.mem_cons.mp hx with rfl | hx
        · exact Nat.le_refl _
        · exact h2 x hx
      · exact h2 x hx
    · intro hc x hx hn
      have ha : e.accuse = true := by simpa using hc
      simp only [h5 ha, Bool.false_eq_true, ite_false] at hx
      rcases h6 (Or.inr ha) x hx hn with hd | hd
      · rcases hs ha x hd with h | h
        · exact absurd h hn
        · exact Or.inr h
      · exact Or.inr hd
    · intro hc hr
      have ha : e.accuse = true := by simpa using hc
      simp only [h5 ha, Bool.false_eq_true, ite_false] at hr
      exact h8 (Or.inr ha) hr
  | reprise t0 hp ht =>
    exact ⟨h1, h2, fun _ x hx => Or.inr (Nat.le_trans (h4 t0 hp x hx) ht), by simp, h5, h6, h7, h8⟩

theorem invariant_accessible {D : Nat} {e : Etat} (h : Accessible D e) : Invariant D e := by
  induction h with
  | debut => exact invariant_initial D
  | pas _ p ih => exact invariant_pas ih p

/-- **T3.** Quels que soient les pertes, retards, doublons, nouveaux essais et arrêts brutaux : si
la dernière commande envoyée est accusée et qu'aucun message abandonné n'est à craindre, la lampe
est dans l'état voulu. -/
theorem T3_dernier_etat {D : Nat} {e : Etat} (h : Accessible D e) (ha : e.accuse = true)
    (hs : SansRisque e) : e.lampe = e.envoye := by
  have i := invariant_accessible h
  refine i.juste (Or.inr ha) fun x hx hn => ?_
  rcases i.suivis (Or.inr ha) x hx hn with hd | hd
  · rcases hs x hd with h | h
    · exact absurd h hn
    · exact h
  · exact hd

/-- **T3 bis.** La répétition lève toujours le risque : accusée après l'extinction des messages
abandonnés, une commande remplit la condition de T3. -/
theorem T3_repetition_suffit (e : Etat) (h : ∀ x ∈ e.doutes, x.2 ≤ e.depart) : SansRisque e :=
  fun x hx => Or.inr (h x hx)

/-- **T3 ter.** Elle n'est pas superflue : sans elle, une commande accusée peut être défaite. -/
theorem T3_repetition_necessaire (D : Nat) (hD : 0 < D) :
    ∃ e, Accessible D e ∧ e.accuse = true ∧ e.enVol = false ∧ e.lampe ≠ e.envoye := by
  refine ⟨_, .pas (.pas (.pas (.pas (.pas (.pas .debut (.envoyer _ 1 rfl rfl))
    (.abandonner _ rfl rfl)) (.envoyer _ 2 rfl rfl)) (.recevoir _ rfl)) (.accuser _ rfl rfl rfl))
    (.retard _ (1, 0 + D) (by simp) (by simpa using hD)), rfl, rfl, by simp⟩

/-- Suite finie de pas. -/
inductive Suite (D : Nat) : Etat → Etat → Prop
  | fin (e) : Suite D e e
  | pas {e e' e''} : Pas D e e' → Suite D e' e'' → Suite D e e''

theorem accessible_suite {D : Nat} {e e' : Etat} (h : Accessible D e) (s : Suite D e e') :
    Accessible D e' := by
  induction s with
  | fin => exact h
  | pas p _ ih => exact ih (.pas h p)

theorem doutes_bornes {D : Nat} {e : Etat} (h : Accessible D e) : ∀ x ∈ e.doutes, x.2 ≤ e.t + D := by
  induction h with
  | debut => simp
  | pas _ p ih =>
    cases p with
    | temps => intro x hx; have := ih x hx; simp only; omega
    | abandonner =>
      intro x hx
      rcases List.mem_cons.mp hx with rfl | hx
      · exact Nat.le_refl _
      · exact ih x hx
    | arret => simp
    | _ => exact ih

theorem attendre (D k : Nat) (e : Etat) : ∀ e', Suite D { e with t := e.t + k } e' → Suite D e e' := by
  induction k generalizing e with
  | zero => intro e' h; exact h
  | succ k ih =>
    intro e' h
    refine .pas (.temps e) (ih _ e' ?_)
    have : e.t + 1 + k = e.t + (k + 1) := by omega
    simpa [this] using h

/-- **T4.** Jamais bloqué : de tout état où le service marche, quoi qu'il se soit passé, attendre
`D` puis un seul échange réussi suffisent à mettre la lampe dans l'état voulu, sans risque restant. -/
theorem T4_jamais_bloque {D : Nat} {e : Etat} (h : Accessible D e) (hp : e.panne = none) (n : Nat) :
    ∃ e', Suite D e e' ∧ e'.accuse = true ∧ SansRisque e' ∧ e'.envoye = n ∧ e'.lampe = n := by
  have libre : ∀ e : Etat, Accessible D e → e.panne = none → e.enVol = false →
      ∃ e', Suite D e e' ∧ e'.accuse = true ∧ SansRisque e' ∧ e'.envoye = n ∧ e'.lampe = n := by
    intro e h hp hv
    exact ⟨_, attendre D D e _ (.pas (.envoyer _ n hv hp) (.pas (.recevoir _ rfl)
      (.pas (.accuser _ rfl rfl hp) (.fin _)))), rfl,
      fun x hx => Or.inr (doutes_bornes h x hx), rfl, rfl⟩
  cases hv : e.enVol with
  | false => exact libre e h hp hv
  | true =>
    have p := Pas.abandonner (D := D) e hv hp
    obtain ⟨e', s, r⟩ := libre _ (.pas h p) hp rfl
    exact ⟨e', .pas p s, r⟩

/-! ## 3. L'optimalité

Un flux de réglages qui se remplacent (un curseur, une extinction). Temps discret ; `A t` : un
réglage arrive à l'instant `t`. Un cycle (envoi, accusé, espacement) dure `τ`. Un réglage est pris
en compte au premier envoi qui le suit, qui porte ce réglage ou un plus récent. Aucun ordonnanceur,
même devin, ne peut le faire avant son arrivée : l'attente majore donc aussi le retard sur
l'ordonnanceur qui connaîtrait l'avenir. -/

abbrev Arrivees := Nat → Bool

/-- Ordonnanceur en ligne : il ne connaît que le passé, et n'a qu'un envoi en vol. -/
structure Politique (τ : Nat) where
  debut : Arrivees → Nat → Bool
  causale : ∀ A B t, (∀ s, s ≤ t → A s = B s) → debut A t = debut B t
  unSeulEnVol : ∀ A s t, debut A s = true → debut A t = true → s < t → s + τ ≤ t

/-- Le registre, avant l'instant `t` : (fin du cycle en cours, un réglage attend). Le cycle commencé
en `t` dure `c t`. -/
def etatRegistre (c : Nat → Nat) (A : Arrivees) : Nat → Nat × Bool
  | 0 => (0, false)
  | t + 1 =>
    let e := etatRegistre c A t
    if (e.2 || A t) && decide (e.1 ≤ t) then (t + c t, false) else (e.1, e.2 || A t)

def debutRegistre (c : Nat → Nat) (A : Arrivees) (t : Nat) : Bool :=
  ((etatRegistre c A t).2 || A t) && decide ((etatRegistre c A t).1 ≤ t)

theorem suite_debut {c A t} (h : debutRegistre c A t = true) :
    etatRegistre c A (t + 1) = (t + c t, false) := by
  unfold debutRegistre at h; simp only [etatRegistre, h, ite_true]

theorem suite_attente {c A t} (h : debutRegistre c A t = false) :
    etatRegistre c A (t + 1) = ((etatRegistre c A t).1, (etatRegistre c A t).2 || A t) := by
  unfold debutRegistre at h; simp only [etatRegistre, h, Bool.false_eq_true, ite_false]

theorem libre_borne {c : Nat → Nat} {τ : Nat} (hc : ∀ t, c t ≤ τ) (hτ : 0 < τ) (A : Arrivees) :
    ∀ t, (etatRegistre c A t).1 + 1 ≤ t + τ := by
  intro t
  induction t with
  | zero => simp [etatRegistre]; omega
  | succ t ih =>
    cases h : debutRegistre c A t with
    | true => rw [suite_debut h]; have := hc t; simp only; omega
    | false => rw [suite_attente h]; simp only; omega

theorem attend_jusqu_au_bout (c : Nat → Nat) (A : Arrivees) : ∀ k t,
    ((etatRegistre c A t).2 || A t) = true → (etatRegistre c A t).1 ≤ t + k →
    ∃ s, t ≤ s ∧ s ≤ t + k ∧ debutRegistre c A s = true := by
  intro k
  induction k with
  | zero =>
    intro t ha hl
    exact ⟨t, Nat.le_refl _, by omega, by simp [debutRegistre, ha]; omega⟩
  | succ k ih =>
    intro t ha hl
    cases h : debutRegistre c A t with
    | true => exact ⟨t, Nat.le_refl _, by omega, h⟩
    | false =>
      have hs := suite_attente h
      obtain ⟨s, h1, h2, h3⟩ := ih (t + 1) (by rw [hs]; simp [ha]) (by rw [hs]; simp only; omega)
      exact ⟨s, by omega, by omega, h3⟩

/-- **T5a.** Avec des cycles d'au plus `τ`, même de durées variables, tout réglage (ou un plus
récent) part moins d'un cycle après son arrivée. -/
theorem T5_attente_bornee {c : Nat → Nat} {τ : Nat} (hc : ∀ t, c t ≤ τ) (hτ : 0 < τ)
    (A : Arrivees) (i : Nat) (hi : A i = true) :
    ∃ t, i ≤ t ∧ t < i + τ ∧ debutRegistre c A t = true := by
  have hl := libre_borne hc hτ A i
  obtain ⟨s, h1, h2, h3⟩ := attend_jusqu_au_bout c A (τ - 1) i (by simp [hi]) (by omega)
  exact ⟨s, h1, by omega, h3⟩

theorem etat_causal (c : Nat → Nat) (A B : Arrivees) : ∀ t, (∀ s, s < t → A s = B s) →
    etatRegistre c A t = etatRegistre c B t := by
  intro t
  induction t with
  | zero => intro _; rfl
  | succ t ih =>
    intro h
    have h1 := ih (fun s hs => h s (by omega))
    have h2 := h t (by omega)
    simp only [etatRegistre, h1, h2]

theorem libre_apres (c : Nat → Nat) (A : Arrivees) (s : Nat) (h : debutRegistre c A s = true) :
    ∀ t, s < t → (∀ r, s < r → r < t → debutRegistre c A r = false) →
    (etatRegistre c A t).1 = s + c s := by
  intro t
  induction t with
  | zero => omega
  | succ t ih =>
    intro hst hr
    by_cases e : s = t
    · subst e; rw [suite_debut h]
    · rw [suite_attente (hr t (by omega) (by omega))]
      exact ih (by omega) (fun r h1 h2 => hr r h1 (by omega))

/-- Le registre est un ordonnanceur en ligne. -/
def ordonnanceur (τ : Nat) : Politique τ where
  debut := debutRegistre (fun _ => τ)
  causale A B t h := by
    have h1 := etat_causal (fun _ => τ) A B t (fun s hs => h s (by omega))
    simp only [debutRegistre, h1, h t (Nat.le_refl _)]
  unSeulEnVol A := by
    -- Le premier envoi qui suit `s` respecte le cycle ; les suivants viennent après lui.
    have premier : ∀ n s t, t - s ≤ n → debutRegistre (fun _ => τ) A s = true →
        debutRegistre (fun _ => τ) A t = true → s < t → s + τ ≤ t := by
      intro n
      induction n with
      | zero => intro s t h1 _ _ h2; omega
      | succ n ih =>
        intro s t hn hs ht hst
        by_cases hr : ∃ r, s < r ∧ r < t ∧ debutRegistre (fun _ => τ) A r = true
        · obtain ⟨r, h1, h2, h3⟩ := hr
          have := ih s r (by omega) hs h3 h1
          omega
        · have hl := libre_apres (fun _ => τ) A s hs t hst (fun r h1 h2 => by
            cases h : debutRegistre (fun _ => τ) A r with
            | false => rfl
            | true => exact absurd ⟨r, h1, h2, h⟩ hr)
          simp only [debutRegistre, Bool.and_eq_true, decide_eq_true_eq] at ht
          omega
    intro s t hs ht hst
    exact premier (t - s) s t (Nat.le_refl _) hs ht hst

/-- **T5b.** Aucun ordonnanceur en ligne ne fait mieux : pour chacun, il existe une suite de
réglages dont l'un attend au moins `τ - 1` (un cycle, à la résolution du temps près). -/
theorem T5_personne_ne_fait_mieux (τ : Nat) (π : Politique τ) :
    ∃ A i, A i = true ∧ ∀ t, i ≤ t → π.debut A t = true → i + τ ≤ t + 1 := by
  by_cases h : ∃ w, w + 1 < τ ∧ π.debut (fun s => s == 0) w = true
  · -- Il envoie le premier réglage en `w` : un second arrive juste après.
    obtain ⟨w, hw, hd⟩ := h
    refine ⟨fun s => s == 0 || s == w + 1, w + 1, by simp, fun t ht hb => ?_⟩
    have same : π.debut (fun s => s == 0 || s == w + 1) w = true := by
      rw [← hd]
      refine π.causale _ _ w (fun s hs => ?_)
      have : (s == w + 1) = false := by simp; omega
      simp [this]
    have := π.unSeulEnVol _ w t same hb (by omega)
    omega
  · -- Il fait attendre le premier réglage.
    refine ⟨fun s => s == 0, 0, by simp, fun t _ hb => ?_⟩
    by_cases ht : t + 1 < τ
    · exact absurd ⟨t, ht, hb⟩ h
    · omega

/-- **T5.** Le registre est optimal au pire cas : il fait attendre tout réglage au plus `τ - 1`, et
aucun ordonnanceur en ligne n'a de meilleure garantie. -/
theorem T5_optimal (τ : Nat) (hτ : 0 < τ) :
    (∀ A i, A i = true → ∃ t, i ≤ t ∧ t + 1 ≤ i + τ ∧ (ordonnanceur τ).debut A t = true) ∧
    (∀ (π : Politique τ) (G : Nat),
      (∀ A i, A i = true → ∃ t, i ≤ t ∧ t ≤ i + G ∧ π.debut A t = true) → τ ≤ G + 1) := by
  constructor
  · intro A i hi
    obtain ⟨t, h1, h2, h3⟩ := T5_attente_bornee (c := fun _ => τ) (fun _ => Nat.le_refl _) hτ A i hi
    exact ⟨t, h1, h2, h3⟩
  · intro π G hG
    obtain ⟨A, i, hi, hb⟩ := T5_personne_ne_fait_mieux τ π
    obtain ⟨t, h1, h2, h3⟩ := hG A i hi
    have := hb t h1 h3
    omega

end Localux

#print axioms Localux.T1_registre_borne
#print axioms Localux.T2_meme_etat_final
#print axioms Localux.T3_dernier_etat
#print axioms Localux.T3_repetition_suffit
#print axioms Localux.T3_repetition_necessaire
#print axioms Localux.T4_jamais_bloque
#print axioms Localux.T5_attente_bornee
#print axioms Localux.T5_optimal
#print axioms Localux.T6_aucun_envoi_superflu
