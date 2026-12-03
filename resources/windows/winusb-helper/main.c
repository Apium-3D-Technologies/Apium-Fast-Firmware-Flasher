// SPDX-License-Identifier: GPL-3.0-only
// Exact-instance installer. Never select the first device with a matching VID/PID.
#include <windows.h>
#include <cfgmgr32.h>
#include <shlobj.h>
#include <setupapi.h>
#include <newdev.h>
#include <stdio.h>
#include <string.h>
#include "libwdi.h"

static BOOL supported(const struct wdi_device_info *d) {
    return (d->vid == 0x2e8a && (d->pid == 0x0003 || d->pid == 0x000f) && d->is_composite && d->mi == 1)
        || (d->vid == 0x0483 && d->pid == 0xdf11 && (!d->is_composite || d->mi == 0));
}
static BOOL missing(const char *id) {
    wchar_t wide_id[MAX_DEVICE_ID_LEN];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, id, -1, wide_id, MAX_DEVICE_ID_LEN)) return FALSE;
    DEVINST node; ULONG status, problem;
    return CM_Locate_DevNodeW(&node, wide_id, CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
        && CM_Get_DevNode_Status(&status, &problem, node, 0) == CR_SUCCESS && problem == 28;
}
static int install_exact(const wchar_t *instance, const wchar_t *directory) {
    wchar_t inf[MAX_PATH];
    if (_snwprintf_s(inf, MAX_PATH, _TRUNCATE, L"%s\\fff-winusb.inf", directory) < 0) return WDI_ERROR_INVALID_PARAM;
    if (!SetupCopyOEMInfW(inf, NULL, SPOST_PATH, 0, NULL, 0, NULL, NULL)) return WDI_ERROR_IO;
    HDEVINFO set = SetupDiCreateDeviceInfoList(NULL, NULL);
    if (set == INVALID_HANDLE_VALUE) return WDI_ERROR_IO;
    SP_DEVINFO_DATA device = {0}; device.cbSize = sizeof(device);
    SP_DEVINSTALL_PARAMS_W params = {0}; params.cbSize = sizeof(params);
    SP_DRVINFO_DATA_W driver = {0}; driver.cbSize = sizeof(driver);
    BOOL restart = FALSE, ok = FALSE;
    if (!SetupDiOpenDeviceInfoW(set, instance, NULL, 0, &device)) goto out;
    ULONG status, problem;
    if (CM_Get_DevNode_Status(&status, &problem, device.DevInst, 0) != CR_SUCCESS || problem != 28) goto out;
    if (!SetupDiGetDeviceInstallParamsW(set, &device, &params)) goto out;
    params.Flags |= DI_ENUMSINGLEINF;
    wcscpy_s(params.DriverPath, MAX_PATH, inf);
    if (!SetupDiSetDeviceInstallParamsW(set, &device, &params)) goto out;
    if (!SetupDiBuildDriverInfoList(set, &device, SPDIT_COMPATDRIVER)) goto out;
    if (!SetupDiEnumDriverInfoW(set, &device, SPDIT_COMPATDRIVER, 0, &driver)) goto out;
    if (CM_Get_DevNode_Status(&status, &problem, device.DevInst, 0) != CR_SUCCESS || problem != 28) goto out;
    // Unlike UpdateDriverForPlugAndPlayDevices, DiInstallDevice binds ONE devnode.
    ok = DiInstallDevice(NULL, set, &device, &driver, 0, &restart);
    SetupDiDestroyDriverInfoList(set, &device, SPDIT_COMPATDRIVER);
out:
    if (!ok) fprintf(stderr, "Exact-interface binding failed: %lu\n", GetLastError());
    SetupDiDestroyDeviceInfoList(set);
    return ok ? WDI_SUCCESS : WDI_ERROR_IO;
}

int wmain(int argc, wchar_t **argv) {
    if (argc == 2 && wcscmp(argv[1], L"--version") == 0) {
        puts("fff-winusb 1; libwdi 1.5.1 9b23b82a; inbox WinUSB; Windows 8+"); return 0;
    }
    if (argc != 3) { fputs("Usage: fff-winusb INSTANCE_ID OUTPUT_DIRECTORY\n", stderr); return 2; }
    if (!IsUserAnAdmin()) { fputs("An administrator process is required.\n", stderr); return 5; }
    char directory[4 * MAX_PATH];
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, argv[2], -1, directory, sizeof(directory), NULL, NULL)) return 2;
    struct wdi_device_info *list = NULL, *chosen = NULL;
    struct wdi_options_create_list scan = { TRUE, FALSE, TRUE };
    int result = wdi_create_list(&list, &scan);
    if (result != WDI_SUCCESS) goto done;
    for (struct wdi_device_info *d = list; d; d = d->next) {
        wchar_t instance[MAX_DEVICE_ID_LEN];
        if (d->device_id && MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, d->device_id, -1, instance, MAX_DEVICE_ID_LEN)
            && CompareStringOrdinal(instance, -1, argv[1], -1, TRUE) == CSTR_EQUAL) {
            if (chosen || !supported(d)) { result = WDI_ERROR_INVALID_PARAM; goto done; }
            chosen = d;
        }
    }
    if (!chosen) { result = WDI_ERROR_NO_DEVICE; goto done; }
    if (!missing(chosen->device_id)) { result = WDI_ERROR_BUSY; goto done; }
    struct wdi_options_prepare_driver prepare = {0};
    prepare.driver_type = WDI_WINUSB;
    prepare.vendor_name = "FFF";
    // libwdi generates and trusts a local package certificate; no custom kernel driver.
    result = wdi_prepare_driver(chosen, directory, "fff-winusb.inf", &prepare);
    if (result != WDI_SUCCESS) goto done;
    if (!missing(chosen->device_id)) { result = WDI_ERROR_BUSY; goto done; }
    result = install_exact(argv[1], argv[2]);
done:
    if (result != WDI_SUCCESS) fprintf(stderr, "WinUSB setup: %s (%d)\n", wdi_strerror(result), result);
    if (list) wdi_destroy_list(list);
    return result == WDI_SUCCESS ? 0 : 1;
}
