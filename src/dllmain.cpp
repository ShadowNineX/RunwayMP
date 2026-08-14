#include <Mod/CppUserModBase.hpp>
#include <stdio.h>

class RunwayMP : public RC::CppUserModBase {
public:
  RunwayMP() : CppUserModBase() {
    ModName = STR("RunwayMP");
    ModVersion = STR("1.0");
    ModDescription = STR("RunwayMP multiplayer mod sample");
    ModAuthors = STR("RunwayMP Team");

    printf("RunwayMP says hello\n");
  }

  ~RunwayMP() override = default;

  auto on_update() -> void override {}
};

#define RUNWAYMP_API __declspec(dllexport)
extern "C" {
RUNWAYMP_API RC::CppUserModBase *start_mod() { return new RunwayMP(); }

RUNWAYMP_API void uninstall_mod(RC::CppUserModBase *mod) { delete mod; }
}
