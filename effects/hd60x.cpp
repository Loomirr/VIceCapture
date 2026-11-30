// HD60 X HID reports documented by Corsair's capture-device-support project.
// Match the camera's USB container before accessing the companion HID interface.
#define NOMINMAX
#include <windows.h>
#include <cfgmgr32.h>
#include <initguid.h>
#include <devpkey.h>
#include <hidsdi.h>
#include <algorithm>
#include <array>
#include <memory>
#include <string>
#include <vector>

#pragma comment(lib, "cfgmgr32.lib")
#pragma comment(lib, "hid.lib")

namespace {
struct Card {
    HANDLE handle = INVALID_HANDLE_VALUE;
    std::vector<BYTE> output;
    bool changed = false;
    bool set_mapping(bool enabled) {
        std::fill(output.begin(), output.end(), 0);
        const BYTE command[] = {6, 6, 6, 0x55, 2, 0x0a, BYTE(enabled)};
        std::copy(std::begin(command), std::end(command), output.begin());
        return HidD_SetOutputReport(handle, output.data(), ULONG(output.size())) != FALSE;
    }
    bool read(BYTE reg, BYTE length, BYTE* bytes) {
        std::fill(output.begin(), output.end(), 0);
        const BYTE command[] = {6, 6, 7, 0x55, 1, reg, length};
        std::copy(std::begin(command), std::end(command), output.begin());
        if (!HidD_SetOutputReport(handle, output.data(), ULONG(output.size()))) return false;
        std::array<BYTE, 0x7ff> reply{}; // Report case 7 and buffer length 0xff.
        reply[0] = 5;
        if (!HidD_GetInputReport(handle, reply.data(), ULONG(reply.size()))) return false;
        std::copy_n(reply.begin() + 1, length, bytes);
        return true;
    }
    ~Card() {
        if (handle == INVALID_HANDLE_VALUE) return;
        if (changed) {
            BYTE mapping = 0;
            if (!read(0x0a, 1, &mapping) || mapping == 0) set_mapping(true);
        }
        CloseHandle(handle);
    }
};

// A Media Foundation camera link can have a trailing reference string (e.g. "\global").
bool container(const wchar_t* link, GUID& id) {
    WCHAR instance[MAX_DEVICE_ID_LEN]{};
    DEVPROPTYPE type{};
    ULONG size = sizeof(instance);
    if (CM_Get_Device_Interface_PropertyW(link, &DEVPKEY_Device_InstanceId,
            &type, reinterpret_cast<PBYTE>(instance), &size, 0) != CR_SUCCESS) return false;
    DEVINST node{};
    if (CM_Locate_DevNodeW(&node, instance, CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS) return false;
    size = sizeof(id);
    return CM_Get_DevNode_PropertyW(node, &DEVPKEY_Device_ContainerId, &type,
        reinterpret_cast<PBYTE>(&id), &size, 0) == CR_SUCCESS && type == DEVPROP_TYPE_GUID
        && !IsEqualGUID(id, GUID_NULL);
}
}

extern "C" void* vice_hd60x_open(const wchar_t* camera) noexcept {
    try {
        GUID card_id{}, hid{};
        if (!container(camera, card_id)) return nullptr;
        HidD_GetHidGuid(&hid);
        ULONG count = 0;
        if (CM_Get_Device_Interface_List_SizeW(&count, &hid, nullptr,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS) return nullptr;
        std::vector<WCHAR> paths(count);
        if (CM_Get_Device_Interface_ListW(&hid, nullptr, paths.data(), count,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS) return nullptr;
        for (const WCHAR* path = paths.data(); *path; path += wcslen(path) + 1) {
            GUID other{};
            if (!container(path, other) || !IsEqualGUID(card_id, other)) continue;
            auto card = std::make_unique<Card>();
            card->handle = CreateFileW(path, GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, OPEN_EXISTING, 0, nullptr);
            if (card->handle == INVALID_HANDLE_VALUE) continue;
            HIDD_ATTRIBUTES attr{sizeof(HIDD_ATTRIBUTES)};
            if (!HidD_GetAttributes(card->handle, &attr) || attr.VendorID != 0x0fd9 ||
                (attr.ProductID != 0x0082 && attr.ProductID != 0x008a)) continue;
            PHIDP_PREPARSED_DATA data{};
            if (!HidD_GetPreparsedData(card->handle, &data)) continue;
            HIDP_CAPS caps{};
            auto status = HidP_GetCaps(data, &caps);
            HidD_FreePreparsedData(data);
            if (status != HIDP_STATUS_SUCCESS || caps.OutputReportByteLength < 7) continue;
            card->output.resize(caps.OutputReportByteLength);
            return card.release();
        }
    } catch (...) {}
    return nullptr;
}

// 1 = verified raw PQ, 0 = SDR, -1 = unverified signal or control unavailable.
extern "C" int vice_hd60x_signal(void* handle) {
    auto& card = *static_cast<Card*>(handle);
    std::array<BYTE, 32> packet{};
    if (!card.read(9, BYTE(packet.size()), packet.data())) return -1;
    if (std::all_of(packet.begin(), packet.end(), [](BYTE x){ return x == 0; })) return 0;
    if (packet[0] != 0x87 || packet[1] != 1 || packet[2] < 26) return -1;
    // Some HD60 X firmware reports an oversized payload. Only 26 bytes are defined.
    unsigned sum = 0;
    for (size_t i = 0; i < 30; ++i) sum += packet[i];
    if ((sum & 255) != 0) return -1;
    const BYTE eotf = packet[4] & 7;
    if (!eotf) return 0;
    if (eotf != 2) return -1;
    BYTE mapping{};
    if (!card.read(0x0a, 1, &mapping) || mapping > 1) return -1;
    if (mapping == 1) {
        if (!card.set_mapping(false)) return -1;
        card.changed = true;
        if (!card.read(0x0a, 1, &mapping) || mapping != 0) return -1;
    }
    return 1;
}
extern "C" void vice_hd60x_close(void* handle) { delete static_cast<Card*>(handle); }
