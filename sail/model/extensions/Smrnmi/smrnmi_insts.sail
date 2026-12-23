// =======================================================================================
// This Sail RISC-V architecture model, comprising all files and
// directories except where otherwise noted is subject the BSD
// two-clause license in the LICENSE file.
//
// SPDX-License-Identifier: BSD-2-Clause
// =======================================================================================

// Smrnmi: resumable non-maskable interrupts, mnret and the
// mnscratch/mnepc/mncause/mnstatus CSRs (Nova P5, authored in
// this fork; absent upstream). Semantics follow the privileged
// specification. NMI trap entry itself (which writes mnepc /
// mncause / mnstatus and clears NMIE) is platform/trap-entry
// machinery outside this clause set, like other trap entry in
// this model; only the return instruction and CSR state are
// modelled. Zicfilp (MNPELP/ELP restore) and Smdbltrp double-
// trap clearing follow the config: both are off in the Nova
// config, and the execute clause mirrors MRET's handling.
function clause currentlyEnabled(Ext_Smrnmi) = hartSupports(Ext_Smrnmi)

register mnscratch : xlenbits
register mnepc : xlenbits
register mncause : xlenbits
// mnstatus fields: MNPP bits 12:11, MNPELP bit 9 (Zicfilp),
// MNPV bit 7, NMIE bit 3; all other bits read as zero.
register mnstatus : xlenbits

mapping clause csr_name_map = 0x740 <-> "mnscratch"
function clause is_CSR_accessible(0x740, _priv, _access_type) =
  currentlyEnabled(Ext_Smrnmi)
function clause read_CSR(0x740) = mnscratch
function clause write_CSR(0x740, value) = { mnscratch = value; Ok(value) }

mapping clause csr_name_map = 0x741 <-> "mnepc"
function clause is_CSR_accessible(0x741, _priv, _access_type) =
  currentlyEnabled(Ext_Smrnmi)
function clause read_CSR(0x741) = mnepc
function clause write_CSR(0x741, value) = {
  mnepc = legalize_xepc(value);
  Ok(mnepc)
}

mapping clause csr_name_map = 0x742 <-> "mncause"
function clause is_CSR_accessible(0x742, _priv, _access_type) =
  currentlyEnabled(Ext_Smrnmi)
function clause read_CSR(0x742) = mncause
function clause write_CSR(0x742, value) = { mncause = value; Ok(value) }

mapping clause csr_name_map = 0x744 <-> "mnstatus"
function clause is_CSR_accessible(0x744, _priv, _access_type) =
  currentlyEnabled(Ext_Smrnmi)
function clause read_CSR(0x744) = mnstatus
function clause write_CSR(0x744, value) = {
  // WARL: reserved bits zero; MNPP legalised like mstatus.MPP;
  // MNPELP only with Zicfilp; NMIE can be set by software but
  // once 1 it cannot be cleared by a CSR write (only NMI entry
  // clears it).
  let mnpp = legalize_nominal_privLevel(value[12..11],
                                        mnstatus[12..11]);
  let mnpelp : bits(1) =
    if hartSupports(Ext_Zicfilp) then value[9] else 0b0;
  let nmie : bits(1) = mnstatus[3] | value[3];
  let new_status : xlenbits =
    (zero_extend(mnpp) << 11) | (zero_extend(mnpelp) << 9) |
    (zero_extend(value[7]) << 7) | (zero_extend(nmie) << 3);
  mnstatus = new_status;
  Ok(mnstatus)
}

union clause instruction = MNRET : unit

mapping clause encdec = MNRET()
  <-> 0b0111000 @ 0b00010 @ 0b00000 @ 0b000 @ 0b00000 @ 0b1110011
  when currentlyEnabled(Ext_Smrnmi)

function clause execute MNRET() = {
  if cur_privilege != Machine
  then Illegal_Instruction()
  else {
    let prev_priv = cur_privilege;
    let mnpp = mnstatus[12..11];
    // MNPV is ignored when MNPP=11 (no virtual M-mode).
    let new_priv = privLevel_bits(
      (mnpp, if mnpp == 0b11 then 0b0 else mnstatus[7]));
    cur_privilege = new_priv;
    // NMIE=1 on return; MNPP reset to U (M if no U), MNPV=0.
    let mnpp_reset =
      privLevel_to_bits(if currentlyEnabled(Ext_U) then User
                        else Machine);
    mnstatus = [mnstatus with 12..11 = mnpp_reset, 7 = 0b0, 3 = 0b1];
    if new_priv != Machine & xret_clears_mstatus_mprv
    then mstatus[MPRV] = 0b0;
    xret_clear_dbltrp(prev_priv, cur_privilege);
    if plat_reservation_invalidate_on_xret then cancel_reservation();
    set_next_pc(mnepc);
    RETIRE_SUCCESS
  }
}

mapping clause assembly = MNRET() <-> "mnret"
