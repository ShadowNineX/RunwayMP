#include "Mod/RunwayMod.hpp"

#define RUNWAYMP_API __declspec(dllexport)

extern "C"
{
    RUNWAYMP_API RC::CppUserModBase *start_mod()
    {
        return new RunwayMod();
    }

    RUNWAYMP_API void uninstall_mod(RC::CppUserModBase *mod)
    {
        delete mod;
    }
}
