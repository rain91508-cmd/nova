// Pillar-1b P2 driver: original upstream Sail execute semantics for
// LSU/AMO/LR-SC/CSR/SYSTEM, with state injection and effect capture.
//
// Protocol (stdin, line based; shared with the phased Rust harness in
// tests/isa_p2_harness.rs):
//   job <id>
//   state priv=<U|S|M|VU|VS> <field>=<hex> ...   (SysState field names)
//   x <reg>=<hex> ...        f <reg>=<hex> ...
//   mem <addr_hex>:<byte_hex> ...               (seed physical memory)
//   inst <enc_hex> <len>                        (repeatable: sequence)
//   end
// Each job fully resets the model (config reset state), applies the
// injected state/registers/memory, then steps each instruction
// execute-only: PC/nextPC/cur_inst set, decode, execute (one ExecuteAs
// indirection), trap entry via the model's own handle_exception /
// exception_handler + transform_exception_context, tick_pc. Fetch,
// interrupt dispatch, triggers, minstret increment and event dispatch
// are NOT modelled (the phased side has no such inputs either).
// Enter_Wait (WFI) is recorded as kind "wait" and PC advances, as if
// the wait exited immediately.
//
// Output: one JSON object per job: per-step kind/cause/tval/tval2/
// excinst/next_pc/priv and callback streams (x/f writes, mem reads/
// writes with access kind + physical address + width + value, CSR
// reads/writes, redirects), plus final architectural state dump
// (priv, pc, SysState fields, x/f registers).
//
// Reservation state is implemented here mirroring ModelImpl with the
// Nova config parameters (set size 2^3, no exact-address requirement,
// no invalidation on same-hart store or xRET); the PlatformInterface
// defaults would make every SC fail. plat_get_16_random_bits returns
// the injected seed_entropy. platform_pending bits MEI/SEI/MSIP/SSIP
// map to the SIG registers; SGEI/VSEI derive from guest_external
// (sig_hgeip) with hgeie/hstatus.VGEIN as in the model.
//
// Usage: drive_p2 <config.json> < jobs
// Nova-authored, BSD-2-Clause (repo-root LICENSE).
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <sstream>
#include <string>
#include <utility>
#include <vector>

#include "sail.h"
#include "rts.h"
#include "sail_config.h"
#include "sail_riscv_model.h"

static std::string read_file(const char *path) {
  FILE *f = fopen(path, "r");
  if (!f) { fprintf(stderr, "drive_p2: cannot open %s\n", path); exit(2); }
  std::string s; char buf[8192]; size_t n;
  while ((n = fread(buf, 1, sizeof buf, f)) > 0) s.append(buf, n);
  fclose(f); return s;
}
static uint64_t parse_hex(const std::string &s) {
  return strtoull(s.c_str(), nullptr, 0);
}
static std::string hex64(uint64_t v) {
  char b[32]; snprintf(b, sizeof b, "\"0x%llx\"", (unsigned long long)v);
  return b;
}

struct MemAcc {
  std::string priv, kind;
  uint64_t paddr; int64_t width; std::string value; // hex, no 0x
};

class Driver : public hart::Model {
public:
  bool recording = false;
  std::vector<std::pair<uint64_t, uint64_t>> xwrites, fwrites, csr_reads, csr_writes;
  std::vector<uint64_t> redirects;
  std::vector<MemAcc> mem_reads, mem_writes;
  uint64_t seed_entropy = 0;
  // reservation (ModelImpl semantics, Nova config parameters)
  bool res_valid = false; uint64_t res_addr = 0, res_set = 0;
  static constexpr uint64_t RES_MASK = ~uint64_t(7); // set size 2^3

  void clear_effects() {
    xwrites.clear(); fwrites.clear(); csr_reads.clear(); csr_writes.clear();
    redirects.clear(); mem_reads.clear(); mem_writes.clear();
  }
  void reset(const std::string &config, bool first) {
    if (!first) model_fini();
    model_init();
    zset_pc_reset_address(0x80000000ULL);
    zinit_model(config.c_str());
    zinit_boot_requirements(UNIT);
    clear_effects(); res_valid = false; seed_entropy = 0;
  }
  static const char *priv_name(hart::zPrivilege p) {
    switch (p) {
    case hart::zUser: return "U";
    case hart::zVirtualUser: return "VU";
    case hart::zSupervisor: return "S";
    case hart::zVirtualSupervisor: return "VS";
    case hart::zMachine: return "M";
    }
    return "?";
  }
  static std::string payload_name(enum hart::zmem_payload p) {
    switch (p) {
    case hart::zData: return "data";
    case hart::zVector: return "vector";
    case hart::zPageTableEntry: return "pte";
    case hart::zShadowStack: return "shadow";
    }
    return "?";
  }
  static std::string access_name(
      const hart::zMemoryAccessTypezIEmem_payloadz5zK &a) {
    using namespace hart;
    char b[128];
    switch (a.kind) {
    case Kind_zLoadzIEmem_payloadz5zK:
      return "load:" + payload_name(a.variants.zLoadzIEmem_payloadz5zK);
    case Kind_zStorezIEmem_payloadz5zK:
      return "store:" + payload_name(a.variants.zStorezIEmem_payloadz5zK);
    case Kind_zLoadExecutezIEmem_payloadz5zK:
      return "load_exec:" + payload_name(a.variants.zLoadExecutezIEmem_payloadz5zK);
    case Kind_zInstructionFetchzIEmem_payloadz5zK: return "fetch";
    case Kind_zLoadReservedzIEmem_payloadz5zK: {
      auto &t = a.variants.zLoadReservedzIEmem_payloadz5zK;
      snprintf(b, sizeof b, "lr:aq=%d,rl=%d:%s", t.ztup0, t.ztup1,
               payload_name(t.ztup2).c_str());
      return b;
    }
    case Kind_zStoreConditionalzIEmem_payloadz5zK: {
      auto &t = a.variants.zStoreConditionalzIEmem_payloadz5zK;
      snprintf(b, sizeof b, "sc:aq=%d,rl=%d:%s", t.ztup0, t.ztup1,
               payload_name(t.ztup2).c_str());
      return b;
    }
    case Kind_zAtomiczIEmem_payloadz5zK: {
      auto &t = a.variants.zAtomiczIEmem_payloadz5zK;
      static const char *ops[] = {"swap","and","or","xor","add","min",
                                  "max","minu","maxu","cas"};
      snprintf(b, sizeof b, "amo:%s,aq=%d,rl=%d:%s", ops[(int)t.ztup0],
               t.ztup1, t.ztup2, payload_name(t.ztup3).c_str());
      return b;
    }
    case Kind_zCacheAccesszIEmem_payloadz5zK: {
      auto &c = a.variants.zCacheAccesszIEmem_payloadz5zK;
      if (c.kind == hart::Kind_zCB_zzero) return "cbo_zero";
      if (c.kind == hart::Kind_zCB_manage) {
        static const char *ops[] = {"cbo_clean","cbo_flush","cbo_inval"};
        return ops[(int)c.variants.zCB_manage];
      }
      static const char *ops[] = {"prefetch_i","prefetch_r","prefetch_w"};
      return ops[(int)c.variants.zCB_prefetch];
    }
    }
    return "?";
  }
  static std::string lbits_hex(lbits v) {
    // value as little-endian byte hex (byte 0 first)
    size_t nbytes = (v.len + 7) / 8;
    std::string out;
    char b[4];
    // export via mpz_export little-endian
    std::vector<unsigned char> buf(nbytes ? nbytes : 1, 0);
    size_t count = 0;
    mpz_export(buf.data(), &count, -1, 1, -1, 0, *v.bits);
    for (size_t i = 0; i < nbytes; i++) {
      snprintf(b, sizeof b, "%02x", buf[i]); out += b;
    }
    return out;
  }

  unit xreg_write_callback(sbits reg, sbits value) override {
    if (recording) xwrites.push_back({reg.bits, value.bits});
    return UNIT;
  }
  unit freg_write_callback(uint64_t reg, sbits value) override {
    if (recording) fwrites.push_back({reg, value.bits});
    return UNIT;
  }
  unit redirect_callback(sbits new_pc) override {
    if (recording) redirects.push_back(new_pc.bits);
    return UNIT;
  }
  unit mem_read_callback(hart::zPrivilege p,
                         hart::zMemoryAccessTypezIEmem_payloadz5zK access,
                         sbits paddr, int64_t width, lbits value) override {
    if (recording)
      mem_reads.push_back({priv_name(p), access_name(access), paddr.bits,
                           width, lbits_hex(value)});
    return UNIT;
  }
  unit mem_write_callback(hart::zPrivilege p,
                          hart::zMemoryAccessTypezIEmem_payloadz5zK access,
                          sbits paddr, int64_t width, lbits value) override {
    if (recording)
      mem_writes.push_back({priv_name(p), access_name(access), paddr.bits,
                            width, lbits_hex(value)});
    return UNIT;
  }
  unit csr_read_callback(uint64_t reg, sbits value) override {
    if (recording) csr_reads.push_back({reg, value.bits});
    return UNIT;
  }
  unit csr_write_callback(uint64_t reg, sbits value) override {
    if (recording) csr_writes.push_back({reg, value.bits});
    return UNIT;
  }
  mach_bits plat_get_16_random_bits(unit) override {
    return seed_entropy & 0xffff;
  }
  unit load_reservation(sbits addr, uint64_t) override {
    res_addr = addr.bits; res_set = addr.bits & RES_MASK; res_valid = true;
    return UNIT;
  }
  bool match_reservation(sbits addr) override {
    return res_valid && (res_set == (addr.bits & RES_MASK));
  }
  unit cancel_reservation(unit) override { res_valid = false; return UNIT; }
  bool valid_reservation(unit) override { return res_valid; }
};

static int cause_code(enum hart::kind_zExceptionType k) {
  using namespace hart;
  switch (k) {
  case Kind_zE_Fetch_Addr_Align: return 0;
  case Kind_zE_Fetch_Access_Fault: return 1;
  case Kind_zE_Illegal_Instr: return 2;
  case Kind_zE_Breakpoint: return 3;
  case Kind_zE_Load_Addr_Align: return 4;
  case Kind_zE_Load_Access_Fault: return 5;
  case Kind_zE_SAMO_Addr_Align: return 6;
  case Kind_zE_SAMO_Access_Fault: return 7;
  case Kind_zE_U_EnvCall: return 8;
  case Kind_zE_S_EnvCall: return 9;
  case Kind_zE_VS_EnvCall: return 10;
  case Kind_zE_M_EnvCall: return 11;
  case Kind_zE_Fetch_Page_Fault: return 12;
  case Kind_zE_Load_Page_Fault: return 13;
  case Kind_zE_Reserved_14: return 14;
  case Kind_zE_SAMO_Page_Fault: return 15;
  case Kind_zE_Double_Trap: return 16;
  case Kind_zE_Reserved_17: return 17;
  case Kind_zE_Software_Check: return 18;
  case Kind_zE_Hardware_Error: return 19;
  case Kind_zE_Fetch_GPage_Fault: return 20;
  case Kind_zE_Load_GPage_Fault: return 21;
  case Kind_zE_Virtual_Instr: return 22;
  case Kind_zE_SAMO_GPage_Fault: return 23;
  default: return -1;
  }
}

// State field accessors. SBITS: sbits member; ZBITS: struct{u64 zbits};
// U64: uint64_t member. Names are SysState field names.
#define SBITS_FIELDS(X) \
  X(cur_inst, zcur_inst) X(mepc, zmepc) X(sepc, zsepc) X(vsepc, zvsepc) \
  X(mtval, zmtval) X(stval, zstval) X(vstval, zvstval) \
  X(mtval2, zmtval2) X(htval, zhtval) X(mtinst, zmtinst) X(htinst, zhtinst) \
  X(mscratch, zmscratch) X(sscratch, zsscratch) X(vsscratch, zvsscratch) \
  X(satp, zsatp) X(vsatp, zvsatp) X(hgatp, zhgatp) \
  X(hgeie, zhgeie) X(vsie, zvsie) X(vsip, zvsip) \
  X(marchid, zmarchid) X(mimpid, zmimpid) X(mhartid, zmhartid) \
  X(mconfigptr, zmconfigptr) X(tselect, ztselect) \
  X(vstart, zvstart) X(vl, zvl)
#define ZBITS_FIELDS(X) \
  X(mstatus, zmstatus) X(hstatus, zhstatus) X(vsstatus, zvsstatus) \
  X(menvcfg, zmenvcfg) X(senvcfg, zsenvcfg) X(henvcfg, zhenvcfg) \
  X(mseccfg, zmseccfg) X(mie, zmie) X(mip, zmip) X(hvip, zhvip) \
  X(medeleg, zmedeleg) X(mideleg, zmideleg) X(hedeleg, zhedeleg) \
  X(hideleg, zhideleg) X(mcounteren, zmcounteren) \
  X(scounteren, zscounteren) X(hcounteren, zhcounteren) \
  X(mcountinhibit, zmcountinhibit) X(fcsr, zfcsr) X(vcsr, zvcsr) \
  X(vtype, zvtype) X(mcause, zmcause) X(scause, zscause) \
  X(vscause, zvscause) X(mtvec, zmtvec) X(stvec, zstvec) \
  X(vstvec, zvstvec) X(mstateen0, zmstateen0) X(mstateen1, zmstateen1) \
  X(mstateen2, zmstateen2) X(mstateen3, zmstateen3) \
  X(hstateen0, zhstateen0) X(hstateen1, zhstateen1) \
  X(hstateen2, zhstateen2) X(hstateen3, zhstateen3) \
  X(sstateen0, zsstateen0) X(sstateen1, zsstateen1) \
  X(sstateen2, zsstateen2) X(sstateen3, zsstateen3) \
  X(mcyclecfg, zmcyclecfg) X(minstretcfg, zminstretcfg) \
  X(tcontrol, ztcontrol) X(mcontext, zmcontext) X(scontext, zscontext)
#define U64_FIELDS(X) \
  X(mcycle, zmcycle) X(minstret, zminstret) X(mvendorid, zmvendorid) \
  X(htimedelta, zhtimedelta) X(stimecmp, zstimecmp) \
  X(vstimecmp, zvstimecmp) X(elp, zelp) X(mtime, zmtime) \
  X(mtimecmp, zmtimecmp)

static void set_zbits(uint64_t &dst, uint64_t v) { dst = v; }
static void set_zbits(sbits &dst, uint64_t v) { dst = sbits{64, v}; }
static uint64_t get_zbits(uint64_t v) { return v; }
static uint64_t get_zbits(sbits v) { return v.bits; }

static bool set_state(Driver &d, const std::string &k, const std::string &v,
                      std::map<std::string, uint64_t> &echo) {
  uint64_t val = parse_hex(v);
  if (k == "priv") {
    if (v == "U") d.zcur_privilege = hart::zUser;
    else if (v == "VU") d.zcur_privilege = hart::zVirtualUser;
    else if (v == "S") d.zcur_privilege = hart::zSupervisor;
    else if (v == "VS") d.zcur_privilege = hart::zVirtualSupervisor;
    else if (v == "M") d.zcur_privilege = hart::zMachine;
    else return false;
    return true;
  }
  if (k == "pc") { d.zPC = sbits{64, val}; d.znextPC = sbits{64, val}; return true; }
  if (k == "next_pc") { d.znextPC = sbits{64, val}; return true; }
  if (k == "misa") { d.zmisa.zbits = sbits{64, val}; return true; }
  if (k == "minstret_increment") { d.zminstret_increment = val != 0; return true; }
  if (k == "seed_entropy") { d.seed_entropy = val; echo[k] = val; return true; }
  if (k == "platform_pending") {
    d.zsig_meip = (val >> 11) & 1; d.zsig_seip = (val >> 9) & 1;
    d.zsig_msip = (val >> 3) & 1; d.zsig_ssip = (val >> 1) & 1;
    echo[k] = val; return true;
  }
  if (k == "guest_external") {
    d.zsig_hgeip = sbits{64, val}; echo[k] = val; return true;
  }
  // Fields with no upstream register in this config (csrind/stateen
  // selects, shadow-stack pointer, VMID derived from hgatp): echoed
  // unchanged so a phased-side change is still flagged.
  if (k == "miselect" || k == "siselect" || k == "vsiselect" ||
      k == "ssp" || k == "vmid") { echo[k] = val; return true; }
  if (k.rfind("pmpcfg", 0) == 0 && k.size() > 6) {
    int i = atoi(k.c_str() + 6);
    if (i >= 0 && i < (int)d.zpmpcfg_n.len) d.zpmpcfg_n.data[i].zbits = val & 0xff;
    return true;
  }
  if (k.rfind("pmpaddr", 0) == 0 && k.size() > 7) {
    int i = atoi(k.c_str() + 7);
    if (i >= 0 && i < (int)d.zpmpaddr_n.len)
      d.zpmpaddr_n.data[i] = sbits{64, val};
    return true;
  }
  if (k.rfind("mhpmcounter", 0) == 0 && k.size() > 11) {
    int i = atoi(k.c_str() + 11);
    if (i >= 0 && i < (int)d.zmhpmcounter.len) d.zmhpmcounter.data[i] = val;
    return true;
  }
  if (k.rfind("mhpmevent", 0) == 0 && k.size() > 9) {
    int i = atoi(k.c_str() + 9);
    if (i >= 0 && i < (int)d.zmhpmevent.len) d.zmhpmevent.data[i] = val;
    return true;
  }
#define X(name, member) if (k == #name) { d.member = sbits{64, val}; return true; }
  SBITS_FIELDS(X)
#undef X
#define X(name, member) if (k == #name) { set_zbits(d.member.zbits, val); return true; }
  ZBITS_FIELDS(X)
#undef X
#define X(name, member) if (k == #name) { d.member = val; return true; }
  U64_FIELDS(X)
#undef X
  return false;
}

static void dump_state(Driver &d, std::ostringstream &os,
                       const std::map<std::string, uint64_t> &echo) {
  os << "\"priv\": \"" << Driver::priv_name(d.zcur_privilege) << "\"";
  os << ", \"pc\": " << hex64(d.zPC.bits);
  os << ", \"state\": {\"misa\": " << hex64(d.zmisa.zbits.bits);
#define X(name, member) os << ", \"" #name "\": " << hex64(d.member.bits);
  SBITS_FIELDS(X)
#undef X
#define X(name, member) os << ", \"" #name "\": " << hex64(get_zbits(d.member.zbits));
  ZBITS_FIELDS(X)
#undef X
#define X(name, member) os << ", \"" #name "\": " << hex64(d.member);
  U64_FIELDS(X)
#undef X
  os << ", \"minstret_increment\": " << hex64(d.zminstret_increment ? 1 : 0);
  for (auto &kv : echo) os << ", \"" << kv.first << "\": " << hex64(kv.second);
  for (size_t i = 0; i < d.zpmpcfg_n.len && i < 64; i++)
    os << ", \"pmpcfg" << i << "\": " << hex64(d.zpmpcfg_n.data[i].zbits);
  for (size_t i = 0; i < d.zpmpaddr_n.len && i < 64; i++)
    os << ", \"pmpaddr" << i << "\": " << hex64(d.zpmpaddr_n.data[i].bits);
  for (size_t i = 0; i < d.zmhpmcounter.len && i < 32; i++)
    os << ", \"mhpmcounter" << i << "\": " << hex64(d.zmhpmcounter.data[i]);
  for (size_t i = 0; i < d.zmhpmevent.len && i < 32; i++)
    os << ", \"mhpmevent" << i << "\": " << hex64(d.zmhpmevent.data[i]);
  os << "}, \"x\": [";
  for (int i = 0; i < 32; i++)
    os << (i ? ", " : "") << hex64(i == 0 ? 0 : d.zrX(i).bits);
  os << "], \"f\": [";
  for (int i = 0; i < 32; i++)
    os << (i ? ", " : "") << hex64(d.zrF(i).bits);
  os << "]";
}

static void dump_pairs(std::ostringstream &os, const char *name,
                       const std::vector<std::pair<uint64_t, uint64_t>> &v) {
  os << ", \"" << name << "\": [";
  for (size_t i = 0; i < v.size(); i++)
    os << (i ? ", " : "") << "[" << v[i].first << ", " << hex64(v[i].second) << "]";
  os << "]";
}
static void dump_mem(std::ostringstream &os, const char *name,
                     const std::vector<MemAcc> &v) {
  os << ", \"" << name << "\": [";
  for (size_t i = 0; i < v.size(); i++)
    os << (i ? ", " : "") << "[\"" << v[i].priv << "\", \"" << v[i].kind
       << "\", " << hex64(v[i].paddr) << ", " << v[i].width << ", \""
       << v[i].value << "\"]";
  os << "]";
}

int main(int argc, char **argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: drive_p2 <config.json>\n");
    return 2;
  }
  std::string config = read_file(argv[1]);
  sail_config_set_string(config.c_str());
  Driver d;
  bool started = false;
  std::string line;
  std::string job_id;
  std::map<std::string, uint64_t> echo;
  std::vector<std::pair<uint64_t, int>> insts;
  std::vector<std::pair<std::string, std::string>> pending_state;
  auto run_job = [&]() {
    std::ostringstream os;
    os << "{\"id\": \"" << job_id << "\", \"steps\": [";
    for (size_t si = 0; si < insts.size(); si++) {
      uint64_t enc = insts[si].first;
      int enc_len = insts[si].second;
      uint64_t pc = d.zPC.bits;
      d.znextPC = sbits{64, pc + enc_len};
      d.zcur_inst = sbits{64, enc};
      d.clear_effects();
      d.recording = true;
      struct hart::zinstruction inst;
      memset(&inst, 0, sizeof inst);
      if (enc_len == 2) d.zext_decode_compressed(&inst, enc & 0xffffULL);
      else d.zext_decode(&inst, enc & 0xffffffffULL);
      struct hart::zinstruction fetched = inst;
      struct hart::zExecutionResult res;
      memset(&res, 0, sizeof res);
      d.zexecute(&res, inst);
      int execute_as = 0;
      struct hart::zinstruction executed = fetched;
      if (res.kind == hart::Kind_zExecuteAs) {
        execute_as = 1;
        executed = res.variants.zExecuteAs;
        memset(&res, 0, sizeof res);
        d.zexecute(&res, executed);
      }
      const char *kind = "unknown";
      int cause = -1;
      uint64_t tval = 0, tval2 = 0, excinst = 0;
      bool has_tval2 = false, has_excinst = false, gva = false;
      using namespace hart;
      switch (res.kind) {
      case Kind_zRetire_Success: kind = "retire"; break;
      case Kind_zEnter_Wait: kind = "wait"; break;
      case Kind_zIllegal_Instruction:
      case Kind_zVirtual_Instruction: {
        bool virt = res.kind == Kind_zVirtual_Instruction;
        kind = virt ? "virtual" : "illegal";
        cause = virt ? 22 : 2;
        tval = enc;
        struct zExceptionType et;
        memset(&et, 0, sizeof et);
        et.kind = virt ? Kind_zE_Virtual_Instr : Kind_zE_Illegal_Instr;
        struct zExceptionContext ctx;
        memset(&ctx, 0, sizeof ctx);
        d.zmake_instr_exception_context(&ctx, et, sbits{64, enc});
        d.zhandle_exception(ctx);
        break;
      }
      case Kind_zTrap: {
        kind = "trap";
        auto &tup = res.variants.zTrap;
        struct zinstr_info info;
        memset(&info, 0, sizeof info);
        info.zcompressed = enc_len == 2;
        info.zexecuted_instruction.kind = Kind_zSomezIUinstructionzK;
        info.zexecuted_instruction.variants.zSomezIUinstructionzK = executed;
        info.zfetch_privilege = d.zcur_privilege;
        info.zfetch_trigger_reentrance = false;
        info.zfetched_instruction = fetched;
        info.zinstbits = enc;
        struct zExceptionContext ctx;
        memset(&ctx, 0, sizeof ctx);
        d.ztransform_exception_context(&ctx, tup.ztup1, info);
        cause = cause_code(ctx.ztrap.kind);
        tval = ctx.zexcinfo.bits;
        gva = ctx.zexcinfo_is_gva;
        if (ctx.zexcinfo2.kind == Kind_zSomezIbzK) {
          has_tval2 = true;
          tval2 = mpz_get_ui(*ctx.zexcinfo2.variants.zSomezIbzK.bits);
        }
        if (ctx.zexcinst.kind == Kind_zSomezIbzK) {
          has_excinst = true;
          excinst = mpz_get_ui(*ctx.zexcinst.variants.zSomezIbzK.bits);
        }
        sbits handler = d.zexception_handler(tup.ztup0, ctx, tup.ztup2);
        d.zset_next_pc(handler);
        break;
      }
      case Kind_zPendingTrigger: kind = "pending_trigger"; break;
      case Kind_zExt_CSR_Check_Failure: kind = "ext_csr_failure"; break;
      case Kind_zExt_ControlAddr_Check_Failure: kind = "ext_control_failure"; break;
      case Kind_zExt_DataAddr_Check_Failure: kind = "ext_data_failure"; break;
      case Kind_zExt_XRET_Priv_Failure: kind = "ext_xret_failure"; break;
      case Kind_zExecuteAs: kind = "execute_as_chain"; break;
      }
      d.ztick_pc(UNIT);
      d.recording = false;
      os << (si ? ", " : "") << "{\"kind\": \"" << kind << "\", \"cause\": "
         << cause << ", \"tval\": " << hex64(tval) << ", \"tval2\": "
         << (has_tval2 ? hex64(tval2) : std::string("null"))
         << ", \"excinst\": " << (has_excinst ? hex64(excinst) : std::string("null"))
         << ", \"gva\": " << (gva ? "true" : "false")
         << ", \"execute_as\": " << execute_as
         << ", \"pc\": " << hex64(pc)
         << ", \"next_pc\": " << hex64(d.zPC.bits)
         << ", \"priv\": \"" << Driver::priv_name(d.zcur_privilege) << "\"";
      dump_pairs(os, "xwrites", d.xwrites);
      dump_pairs(os, "fwrites", d.fwrites);
      dump_mem(os, "mem_reads", d.mem_reads);
      dump_mem(os, "mem_writes", d.mem_writes);
      dump_pairs(os, "csr_reads", d.csr_reads);
      dump_pairs(os, "csr_writes", d.csr_writes);
      os << ", \"redirects\": [";
      for (size_t i = 0; i < d.redirects.size(); i++)
        os << (i ? ", " : "") << hex64(d.redirects[i]);
      os << "]}";
    }
    os << "], \"final\": {";
    dump_state(d, os, echo);
    os << "}}\n";
    fputs(os.str().c_str(), stdout);
    fflush(stdout);
  };
  char buf[65536];
  while (fgets(buf, sizeof buf, stdin)) {
    std::istringstream is(buf);
    std::string cmd;
    if (!(is >> cmd)) continue;
    if (cmd == "job") {
      is >> job_id;
      d.reset(config, !started);
      started = true;
      echo.clear(); insts.clear(); pending_state.clear();
    } else if (cmd == "state") {
      // Deferred: applied at `end`, after x/f injection (wF dirties
      // mstatus.FS, which must not pollute the injected snapshot).
      std::string tok;
      while (is >> tok) {
        auto eq = tok.find('=');
        if (eq == std::string::npos) {
          fprintf(stderr, "drive_p2: bad state token %s\n", tok.c_str());
          return 2;
        }
        pending_state.emplace_back(tok.substr(0, eq), tok.substr(eq + 1));
      }
    } else if (cmd == "x" || cmd == "f") {
      std::string tok;
      while (is >> tok) {
        auto eq = tok.find('=');
        int r = atoi(tok.c_str());
        uint64_t v = parse_hex(tok.substr(eq + 1));
        if (cmd == "x") { if (r != 0) d.zwX(r, sbits{64, v}); }
        else d.zwF(r, sbits{64, v});
      }
    } else if (cmd == "mem") {
      std::string tok;
      while (is >> tok) {
        auto colon = tok.find(':');
        uint64_t addr = parse_hex(tok.substr(0, colon));
        std::string bytes = tok.substr(colon + 1);
        for (size_t i = 0; i + 1 < bytes.size(); i += 2) {
          unsigned byte = strtoul(bytes.substr(i, 2).c_str(), nullptr, 16);
          write_mem(addr + i / 2, byte);
        }
      }
    } else if (cmd == "inst") {
      std::string enc; int len;
      is >> enc >> len;
      insts.push_back({parse_hex(enc), len});
    } else if (cmd == "end") {
      for (auto &kv : pending_state) {
        if (!set_state(d, kv.first, kv.second, echo)) {
          fprintf(stderr, "drive_p2: bad state token %s=%s\n",
                  kv.first.c_str(), kv.second.c_str());
          return 2;
        }
      }
      run_job();
    } else if (cmd[0] == '#') {
      continue;
    } else {
      fprintf(stderr, "drive_p2: bad command %s\n", cmd.c_str());
      return 2;
    }
  }
  return 0;
}
