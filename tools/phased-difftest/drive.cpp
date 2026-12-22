// Pillar-1b execute-only driver: original upstream Sail execute semantics.
//
// Reads jobs (one per line, whitespace separated) on stdin:
//   <id> <xlen> <enc_hex> <enc_len> <pc_hex> <reg>=<val_hex>[,<reg>=<val_hex>...]
// "-" as the last field means no register assignments.
// Jobs must be grouped by xlen (the caller sorts); the model is
// re-initialised whenever xlen changes, and fully reset for every job so
// each vector runs against a clean mini-state (reset privilege/CSR/misa
// from the supplied config, then the job's register assignments and PC).
//
// Per job this replicates the fetch/execute preamble of the model's step
// function that execute() itself depends on, without fetching:
//   PC = pc, nextPC = PC + enc_len, decode (compressed iff enc_len == 2),
//   execute, following one ExecuteAs indirection (compressed expansion).
// Fetch faults, PMP/translation on the PC, interrupts and triggers are
// therefore not modelled; jump-target alignment checks inside execute
// (jump_to) are.
//
// Output: one JSON object per job on stdout with the ExecutionResult kind,
// trap cause (when applicable), nextPC after execute, whether control was
// redirected (redirect_callback: taken branch / jump, even to the
// fall-through address), x-register writes observed during execute, and
// memory/CSR access counts (expected zero for the admitted categories).
//
// Usage: drive <config_rv64.json> <config_rv32.json> < jobs
// Nova-authored; no licence claim (Nova licence unchosen).
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <utility>
#include <vector>

#include "sail.h"
#include "sail_config.h"
#include "sail_riscv_model.h"

static std::string read_file(const char *path) {
  FILE *f = fopen(path, "r");
  if (!f) {
    fprintf(stderr, "drive: cannot open %s\n", path);
    exit(2);
  }
  std::string s;
  char buf[8192];
  size_t n;
  while ((n = fread(buf, 1, sizeof buf, f)) > 0) s.append(buf, n);
  fclose(f);
  return s;
}

class Driver : public hart::Model {
public:
  bool recording = false;
  std::vector<std::pair<uint64_t, uint64_t>> xwrites;
  std::vector<uint64_t> redirects;
  int mem_reads = 0, mem_writes = 0, csr_reads = 0, csr_writes = 0;

  void clear_effects() {
    xwrites.clear();
    redirects.clear();
    mem_reads = mem_writes = csr_reads = csr_writes = 0;
  }
  void reset(const std::string &config, uint64_t pc) {
    model_fini();
    model_init();
    zset_pc_reset_address(pc);
    zinit_model(config.c_str());
    zinit_boot_requirements(UNIT);
    clear_effects();
  }
  void first_init(const std::string &config, uint64_t pc) {
    model_init();
    zset_pc_reset_address(pc);
    zinit_model(config.c_str());
    zinit_boot_requirements(UNIT);
    clear_effects();
  }
  void set_x(int r, uint64_t v) {
    sbits s{(uint64_t)zxlen, v};
    (void)zwX(r, s);
  }
  void set_pc(uint64_t pc, uint64_t npc) {
    sbits p{(uint64_t)zPC.len, pc};
    sbits n{(uint64_t)znextPC.len, npc};
    zPC = p;
    znextPC = n;
  }

  unit xreg_write_callback(sbits reg, sbits value) override {
    if (recording) xwrites.push_back({reg.bits, value.bits});
    return UNIT;
  }
  unit redirect_callback(sbits new_pc) override {
    if (recording) redirects.push_back(new_pc.bits);
    return UNIT;
  }
  unit mem_read_callback(hart::zPrivilege,
                         hart::zMemoryAccessTypezIEmem_payloadz5zK access,
                         sbits, int64_t, lbits) override {
    if (recording &&
        access.kind != hart::Kind_zInstructionFetchzIEmem_payloadz5zK)
      mem_reads++;
    return UNIT;
  }
  unit mem_write_callback(hart::zPrivilege,
                          hart::zMemoryAccessTypezIEmem_payloadz5zK, sbits,
                          int64_t, lbits) override {
    if (recording) mem_writes++;
    return UNIT;
  }
  unit csr_read_callback(uint64_t, sbits) override {
    if (recording) csr_reads++;
    return UNIT;
  }
  unit csr_write_callback(uint64_t, sbits) override {
    if (recording) csr_writes++;
    return UNIT;
  }
};

// ExceptionType kind -> architectural cause code (model/core/types.sail
// exceptionType_bits). -1 for extension/reserved kinds not expected here.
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

static const char *kind_name(enum hart::kind_zExecutionResult k) {
  using namespace hart;
  switch (k) {
  case Kind_zRetire_Success: return "retire";
  case Kind_zIllegal_Instruction: return "illegal";
  case Kind_zVirtual_Instruction: return "virtual";
  case Kind_zTrap: return "trap";
  case Kind_zExecuteAs: return "execute_as";
  case Kind_zEnter_Wait: return "enter_wait";
  case Kind_zPendingTrigger: return "pending_trigger";
  case Kind_zExt_CSR_Check_Failure: return "ext_csr_check_failure";
  case Kind_zExt_ControlAddr_Check_Failure: return "ext_control_addr_failure";
  case Kind_zExt_DataAddr_Check_Failure: return "ext_data_addr_failure";
  case Kind_zExt_XRET_Priv_Failure: return "ext_xret_priv_failure";
  }
  return "unknown";
}

int main(int argc, char **argv) {
  if (argc != 3) {
    fprintf(stderr, "usage: drive <config_rv64.json> <config_rv32.json>\n");
    return 2;
  }
  std::string config64 = read_file(argv[1]);
  std::string config32 = read_file(argv[2]);

  Driver d;
  int cur_xlen = 0;
  bool started = false;
  char line[8192];
  while (fgets(line, sizeof line, stdin)) {
    long id;
    int xlen, enc_len;
    unsigned long long enc, pc;
    char regs[4096];
    if (sscanf(line, "%ld %d %llx %d %llx %4095s", &id, &xlen, &enc,
               &enc_len, &pc, regs) != 6) {
      if (line[0] == '\n' || line[0] == '#') continue;
      fprintf(stderr, "drive: bad job line: %s", line);
      return 2;
    }
    const std::string &config = (xlen == 32) ? config32 : config64;
    if (!started) {
      sail_config_set_string(config.c_str());
      d.first_init(config, pc);
      started = true;
    } else {
      if (xlen != cur_xlen) sail_config_set_string(config.c_str());
      d.reset(config, pc);
    }
    cur_xlen = xlen;
    if ((int)d.zxlen != xlen) {
      fprintf(stderr, "drive: job %ld xlen=%d but model zxlen=%lld\n", id,
              xlen, (long long)d.zxlen);
      return 2;
    }
    uint64_t mask = xlen == 64 ? ~0ULL : 0xffffffffULL;
    pc &= mask;
    d.recording = false;
    if (strcmp(regs, "-") != 0) {
      char *save = nullptr;
      for (char *tok = strtok_r(regs, ",", &save); tok;
           tok = strtok_r(nullptr, ",", &save)) {
        int r;
        unsigned long long v;
        if (sscanf(tok, "%d=%llx", &r, &v) != 2 || r < 0 || r > 31) {
          fprintf(stderr, "drive: bad reg assignment %s\n", tok);
          return 2;
        }
        if (r != 0) d.set_x(r, v & mask);
      }
    }
    d.set_pc(pc, (pc + enc_len) & mask);
    d.clear_effects();
    d.recording = true;

    struct hart::zinstruction inst;
    memset(&inst, 0, sizeof inst);
    if (enc_len == 2)
      d.zext_decode_compressed(&inst, enc & 0xffffULL);
    else
      d.zext_decode(&inst, enc & 0xffffffffULL);
    struct hart::zExecutionResult res;
    memset(&res, 0, sizeof res);
    d.zexecute(&res, inst);
    int execute_as = 0;
    if (res.kind == hart::Kind_zExecuteAs) {
      execute_as = 1;
      struct hart::zinstruction inner = res.variants.zExecuteAs;
      memset(&res, 0, sizeof res);
      d.zexecute(&res, inner);
    }
    d.recording = false;

    int cause = -1;
    unsigned long long tval = 0;
    if (res.kind == hart::Kind_zTrap) {
      auto &ctx = res.variants.zTrap.ztup1;
      cause = cause_code(ctx.ztrap.kind);
      tval = ctx.zexcinfo.bits;
    } else if (res.kind == hart::Kind_zIllegal_Instruction) {
      cause = 2;
    } else if (res.kind == hart::Kind_zVirtual_Instruction) {
      cause = 22;
    }
    printf("{\"id\": %ld, \"kind\": \"%s\", \"cause\": %d, \"tval\": \"0x%llx\", "
           "\"next_pc\": \"0x%llx\", \"execute_as\": %d, \"redirects\": [",
           id, kind_name(res.kind), cause, tval,
           (unsigned long long)(d.znextPC.bits & mask), execute_as);
    for (size_t i = 0; i < d.redirects.size(); i++)
      printf("%s\"0x%llx\"", i ? ", " : "",
             (unsigned long long)(d.redirects[i] & mask));
    printf("], \"xwrites\": [");
    for (size_t i = 0; i < d.xwrites.size(); i++)
      printf("%s[%llu, \"0x%llx\"]", i ? ", " : "",
             (unsigned long long)d.xwrites[i].first,
             (unsigned long long)(d.xwrites[i].second & mask));
    printf("], \"mem_reads\": %d, \"mem_writes\": %d, \"csr_reads\": %d, "
           "\"csr_writes\": %d}\n",
           d.mem_reads, d.mem_writes, d.csr_reads, d.csr_writes);
    fflush(stdout);
  }
  return 0;
}
