#include "MenuManager.hpp"
#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/FProperty.hpp>
#include <Unreal/UFunction.hpp>
#include <DynamicOutput/DynamicOutput.hpp>
#include <Windows.h>

#include <Windows.h>

static bool IsObjectValid(RC::Unreal::UObject *obj) {
  if (!obj)
    return false;
  constexpr auto invalid_flags = static_cast<RC::Unreal::EObjectFlags>(
      static_cast<uint32_t>(RC::Unreal::RF_BeginDestroyed) |
      static_cast<uint32_t>(RC::Unreal::RF_FinishDestroyed));
  return !obj->HasAnyFlags(invalid_flags);
}

static RC::Unreal::UObject *GetObjectProperty(RC::Unreal::UObject *obj, const wchar_t *prop_name) {
  if (!obj || !IsObjectValid(obj))
    return nullptr;
  auto prop = obj->GetPropertyByNameInChain(prop_name);
  if (!prop)
    return nullptr;
  auto obj_prop = static_cast<RC::Unreal::FObjectProperty *>(prop);
  if (!obj_prop)
    return nullptr;
  auto val_ptr = obj_prop->ContainerPtrToValuePtr<void>(obj);
  if (!val_ptr)
    return nullptr;
  return obj_prop->GetObjectPropertyValue(val_ptr);
}

auto MenuManager::SetButtonLabel(RC::Unreal::UObject* button_obj, const wchar_t* label) -> void {
  if (!button_obj || !IsObjectValid(button_obj)) return;

  auto button_text_prop = button_obj->GetPropertyByNameInChain(STR("buttonText"));
  if (button_text_prop) {
    auto ptr = button_text_prop->ContainerPtrToValuePtr<void>(button_obj);
    if (ptr) {
      struct { RC::Unreal::FText val; } temp_text{ RC::Unreal::FText(label) };
      button_text_prop->CopyCompleteValue(ptr, &temp_text.val);
    }
  }

  for (const auto* prop_name : { STR("displayedText"), STR("TextBlock_2") }) {
    auto displayed_text_prop = button_obj->GetPropertyByNameInChain(prop_name);
    if (displayed_text_prop) {
      auto obj_prop = static_cast<RC::Unreal::FObjectProperty*>(displayed_text_prop);
      if (obj_prop) {
        auto val_ptr = obj_prop->ContainerPtrToValuePtr<void>(button_obj);
        if (val_ptr) {
          auto text_block = obj_prop->GetObjectPropertyValue(val_ptr);
          if (text_block && IsObjectValid(text_block)) {
            auto set_text_func = text_block->GetFunctionByNameInChain(STR("SetText"));
            if (set_text_func) {
              struct { RC::Unreal::FText InText; } text_params{ RC::Unreal::FText(label) };
              text_block->ProcessEvent(set_text_func, &text_params);
            }
          }
        }
      }
    }
  }
}

auto MenuManager::inject_runway_button(RC::Unreal::UObject *main_menu_obj) -> void {
  if (!main_menu_obj || !IsObjectValid(main_menu_obj) ||
      main_menu_obj->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject))
    return;

  auto vert_box = GetObjectProperty(main_menu_obj, STR("VerticalBox_158"));
  if (!vert_box || !IsObjectValid(vert_box))
    return;

  auto settings_btn = GetObjectProperty(main_menu_obj, STR("settings"));
  if (!settings_btn)
    settings_btn = GetObjectProperty(main_menu_obj, STR("exitGame"));
  if (!settings_btn)
    settings_btn = GetObjectProperty(main_menu_obj, STR("newCampaignButton"));
  if (!settings_btn)
    settings_btn = GetObjectProperty(main_menu_obj, STR("onlineLevels"));
  if (!settings_btn)
    settings_btn = GetObjectProperty(main_menu_obj, STR("levelEditor"));
  if (!settings_btn)
    settings_btn = GetObjectProperty(main_menu_obj, STR("shop"));
  if (!settings_btn)
    settings_btn = GetObjectProperty(main_menu_obj, STR("credits"));
  if (!settings_btn)
    settings_btn =
        RC::Unreal::UObjectGlobals::FindFirstOf(STR("customButton_C"));
  if (settings_btn &&
      settings_btn->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject))
    settings_btn = nullptr;

  if (m_runway_button && IsObjectValid(m_runway_button)) {
    auto get_idx_func = vert_box->GetFunctionByNameInChain(STR("GetChildIndex"));
    if (get_idx_func) {
      struct { RC::Unreal::UObject* Content; int32_t ReturnValue{-1}; } idx_p{ m_runway_button, -1 };
      vert_box->ProcessEvent(get_idx_func, &idx_p);
      if (idx_p.ReturnValue >= 0) {
        // Button is already inside VerticalBox_158. Sync visibility and opacity from game buttons.
        if (settings_btn && IsObjectValid(settings_btn)) {
          auto get_op = settings_btn->GetFunctionByNameInChain(STR("GetRenderOpacity"));
          auto set_op = m_runway_button->GetFunctionByNameInChain(STR("SetRenderOpacity"));
          if (get_op && set_op) {
            struct { float ReturnValue{1.0f}; } op_r{};
            settings_btn->ProcessEvent(get_op, &op_r);
            struct { float InOpacity; } op_p{ op_r.ReturnValue };
            m_runway_button->ProcessEvent(set_op, &op_p);
          }
          auto get_vis = settings_btn->GetFunctionByNameInChain(STR("GetVisibility"));
          auto set_vis = m_runway_button->GetFunctionByNameInChain(STR("SetVisibility"));
          if (get_vis && set_vis) {
            struct { uint8_t ReturnValue{0}; } vis_r{};
            settings_btn->ProcessEvent(get_vis, &vis_r);
            struct { uint8_t InVisibility; } vis_p{ vis_r.ReturnValue };
            m_runway_button->ProcessEvent(set_vis, &vis_p);
          }
        } else {
          auto set_vis_func = m_runway_button->GetFunctionByNameInChain(STR("SetVisibility"));
          if (set_vis_func) {
            struct { uint8_t InVisibility; } vis_p{ 0 }; // ESlateVisibility::Visible
            m_runway_button->ProcessEvent(set_vis_func, &vis_p);
          }
          auto set_op_func = m_runway_button->GetFunctionByNameInChain(STR("SetRenderOpacity"));
          if (set_op_func) {
            struct { float InOpacity; } op_p{ 1.0f };
            m_runway_button->ProcessEvent(set_op_func, &op_p);
          }
        }
        return;
      }
    }
  }

  // Not in VerticalBox_158. Prepare to inject.
  m_runway_button = nullptr;
  m_injected_menu = main_menu_obj;

  if (!settings_btn || !IsObjectValid(settings_btn))
    return;

  auto lib_class = static_cast<RC::Unreal::UClass *>(
      RC::Unreal::UObjectGlobals::FindFirstOf(STR("WidgetBlueprintLibrary")));
  RC::Unreal::UObject *lib_cdo =
      lib_class ? lib_class->GetClassDefaultObject() : nullptr;
  if (!lib_cdo) {
    lib_cdo = RC::Unreal::UObjectGlobals::FindObject(
        nullptr, nullptr, STR("/Script/UMG.Default__WidgetBlueprintLibrary"));
  }

  if (vert_box && settings_btn && lib_cdo) {
    auto create_func = lib_cdo->GetFunctionByNameInChain(STR("Create"));
    if (create_func) {
      auto pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PC_MainMenu_C"));
      if (!pc || pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject)) {
        pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PlayerController"));
      }
      if (pc && pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject))
        pc = nullptr;

      auto world_ctx = pc ? pc : main_menu_obj;

      struct {
        RC::Unreal::UObject *WorldContextObject;
        RC::Unreal::UClass *WidgetType;
        RC::Unreal::UObject *OwningPlayer;
        RC::Unreal::UObject *ReturnValue;
      } create_params{world_ctx, settings_btn->GetClassPrivate(), pc, nullptr};

      lib_cdo->ProcessEvent(create_func, &create_params);
      auto new_btn = create_params.ReturnValue;

      if (new_btn && IsObjectValid(new_btn)) {
        SetButtonLabel(new_btn, STR("RUNWAY MP"));

        auto insert_child_func =
            vert_box->GetFunctionByNameInChain(STR("InsertChildAt"));
        RC::Unreal::UObject *slot_obj = nullptr;

        if (insert_child_func) {
          struct {
            int32_t Index;
            RC::Unreal::UObject *Content;
            RC::Unreal::UObject *ReturnValue;
          } insert_params{1, new_btn, nullptr};
          vert_box->ProcessEvent(insert_child_func, &insert_params);
          slot_obj = insert_params.ReturnValue;
        }

        if (!slot_obj) {
          auto add_child_func =
              vert_box->GetFunctionByNameInChain(STR("AddChildToVerticalBox"));
          if (!add_child_func)
            add_child_func =
                vert_box->GetFunctionByNameInChain(STR("AddChild"));
          if (add_child_func) {
            struct {
              RC::Unreal::UObject *Content;
              RC::Unreal::UObject *ReturnValue;
            } add_params{new_btn, nullptr};
            vert_box->ProcessEvent(add_child_func, &add_params);
            slot_obj = add_params.ReturnValue;
          }
        }

        if (slot_obj && IsObjectValid(slot_obj)) {
          auto set_padding_func = slot_obj->GetFunctionByNameInChain(STR("SetPadding"));
          if (set_padding_func) {
            struct FMargin { float Left{0.0f}, Top{-50.0f}, Right{0.0f}, Bottom{-50.0f}; };
            struct { FMargin InPadding; } pad_params{ {0.0f, -50.0f, 0.0f, -50.0f} };
            slot_obj->ProcessEvent(set_padding_func, &pad_params);
          }
        }

        // Shift VerticalBox_158 up slightly (-25px) to keep all buttons perfectly framed
        auto set_trans_func = vert_box->GetFunctionByNameInChain(STR("SetRenderTranslation"));
        if (set_trans_func) {
          struct FVector2D { float X{0.0f}; float Y{-25.0f}; };
          struct { FVector2D Translation; } trans_params{ {0.0f, -25.0f} };
          vert_box->ProcessEvent(set_trans_func, &trans_params);
        }

        m_runway_button = new_btn;
        RC::Output::send<RC::LogLevel::Error>(
            STR("[RunwayMP-Inject] Successfully inserted RUNWAY MP main menu button at index 1!\n"));
      }
    }
  }
}

auto MenuManager::open_mp_menu(RC::Unreal::UObject *main_menu_obj, NetworkManager& net_mgr) -> void {
  if (!main_menu_obj || !IsObjectValid(main_menu_obj))
    return;

  RC::Output::send<RC::LogLevel::Error>(
      STR("[RunwayMP-UI] Constructing UMG Multiplayer Lobby Window with Text Input...\n"));

  auto pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PC_MainMenu_C"));
  if (!pc || pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject)) {
    pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PlayerController"));
  }
  if (pc && pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject)) pc = nullptr;
  auto world_ctx = pc ? pc : main_menu_obj;

  auto lib_class = static_cast<RC::Unreal::UClass *>(
      RC::Unreal::UObjectGlobals::FindFirstOf(STR("WidgetBlueprintLibrary")));
  RC::Unreal::UObject *lib_cdo =
      lib_class ? lib_class->GetClassDefaultObject() : nullptr;
  if (!lib_cdo) {
    lib_cdo = RC::Unreal::UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.Default__WidgetBlueprintLibrary"));
  }

  if (!m_mp_menu_widget || !IsObjectValid(m_mp_menu_widget)) {
    auto popup_class = static_cast<RC::Unreal::UClass*>(RC::Unreal::UObjectGlobals::FindObject(nullptr, nullptr, STR("/Game/mainMenu/levelEditor/confirmationPopupWidget.confirmationPopupWidget_C")));
    if (!popup_class) popup_class = static_cast<RC::Unreal::UClass*>(RC::Unreal::UObjectGlobals::FindFirstOf(STR("confirmationPopupWidget_C")));
    
    if (popup_class && lib_cdo) {
      auto create_func = lib_cdo->GetFunctionByNameInChain(STR("Create"));
      if (create_func) {
        struct {
          RC::Unreal::UObject *WorldContextObject;
          RC::Unreal::UClass *WidgetType;
          RC::Unreal::UObject *OwningPlayer;
          RC::Unreal::UObject *ReturnValue;
        } create_params{world_ctx, popup_class, pc, nullptr};
        lib_cdo->ProcessEvent(create_func, &create_params);
        m_mp_menu_widget = create_params.ReturnValue;
      }
    }
  }

  if (!m_mp_menu_widget || !IsObjectValid(m_mp_menu_widget)) {
    RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-UI] Failed to spawn confirmationPopupWidget_C!\n"));
    return;
  }

  auto add_to_viewport_func = m_mp_menu_widget->GetFunctionByNameInChain(STR("AddToViewport"));
  if (add_to_viewport_func) {
    struct { int32_t ZOrder; } params{100};
    m_mp_menu_widget->ProcessEvent(add_to_viewport_func, &params);
  }

  auto widget_tree_prop = m_mp_menu_widget->GetPropertyByNameInChain(STR("WidgetTree"));
  RC::Unreal::UObject* widget_tree = nullptr;
  if (widget_tree_prop) {
    auto obj_prop = static_cast<RC::Unreal::FObjectProperty*>(widget_tree_prop);
    if (obj_prop) {
      auto val_ptr = obj_prop->ContainerPtrToValuePtr<void>(m_mp_menu_widget);
      if (val_ptr) {
        widget_tree = obj_prop->GetObjectPropertyValue(val_ptr);
      }
    }
  }

  // Expand SizeBox_4 so all content fits comfortably inside the popup window
  auto size_box_4 = GetObjectProperty(m_mp_menu_widget, STR("SizeBox_4"));
  if (size_box_4 && IsObjectValid(size_box_4)) {
    auto set_max_w = size_box_4->GetFunctionByNameInChain(STR("SetMaxDesiredWidth"));
    if (set_max_w) {
      struct { float InMaxDesiredWidth; } w_params{ 3400.0f };
      size_box_4->ProcessEvent(set_max_w, &w_params);
    }
    auto set_max_h = size_box_4->GetFunctionByNameInChain(STR("SetMaxDesiredHeight"));
    if (set_max_h) {
      struct { float InMaxDesiredHeight; } h_params{ 900.0f };
      size_box_4->ProcessEvent(set_max_h, &h_params);
    }
  }

  auto spawn_internal_widget = [&](const wchar_t* class_name) -> RC::Unreal::UObject* {
    std::wstring path = STR("/Script/UMG.");
    path += class_name;
    auto uclass = static_cast<RC::Unreal::UClass*>(RC::Unreal::UObjectGlobals::FindObject(nullptr, nullptr, path.c_str()));
    if (uclass && widget_tree && IsObjectValid(widget_tree)) {
      auto construct_func = widget_tree->GetFunctionByNameInChain(STR("ConstructWidget"));
      if (construct_func) {
        struct {
          RC::Unreal::UClass* WidgetClass;
          RC::Unreal::FName WidgetName;
          RC::Unreal::UObject* ReturnValue;
        } c_params{uclass, RC::Unreal::FName{}, nullptr};
        widget_tree->ProcessEvent(construct_func, &c_params);
        if (c_params.ReturnValue) return c_params.ReturnValue;
      }
    }
    if (uclass) {
      RC::Unreal::FStaticConstructObjectParameters params{uclass, widget_tree ? widget_tree : m_mp_menu_widget};
      return RC::Unreal::UObjectGlobals::StaticConstructObject(params);
    }
    return nullptr;
  };

  // Create IP and Port textboxes
  if (!m_ip_input_widget || !IsObjectValid(m_ip_input_widget)) {
    m_ip_input_widget = spawn_internal_widget(STR("EditableTextBox"));
    if (!m_ip_input_widget) m_ip_input_widget = spawn_internal_widget(STR("EditableText"));

    if (m_ip_input_widget) {
      auto set_text_func = m_ip_input_widget->GetFunctionByNameInChain(STR("SetText"));
      if (set_text_func) {
        struct { RC::Unreal::FText InText; } text_params{ RC::Unreal::FText(STR("127.0.0.1")) };
        m_ip_input_widget->ProcessEvent(set_text_func, &text_params);
      }
      auto set_hint_func = m_ip_input_widget->GetFunctionByNameInChain(STR("SetHintText"));
      if (set_hint_func) {
        struct { RC::Unreal::FText InHintText; } hint_params{ RC::Unreal::FText(STR("SERVER IP")) };
        m_ip_input_widget->ProcessEvent(set_hint_func, &hint_params);
      }
      auto set_just_func = m_ip_input_widget->GetFunctionByNameInChain(STR("SetJustification"));
      if (set_just_func) {
        struct { uint8_t InJustification; } just_params{ 1 }; // ETextJustify::Center
        m_ip_input_widget->ProcessEvent(set_just_func, &just_params);
      }
    }
  }

  if (!m_port_input_widget || !IsObjectValid(m_port_input_widget)) {
    m_port_input_widget = spawn_internal_widget(STR("EditableTextBox"));
    if (!m_port_input_widget) m_port_input_widget = spawn_internal_widget(STR("EditableText"));

    if (m_port_input_widget) {
      auto set_text_func = m_port_input_widget->GetFunctionByNameInChain(STR("SetText"));
      if (set_text_func) {
        struct { RC::Unreal::FText InText; } text_params{ RC::Unreal::FText(STR("7777")) };
        m_port_input_widget->ProcessEvent(set_text_func, &text_params);
      }
      auto set_hint_func = m_port_input_widget->GetFunctionByNameInChain(STR("SetHintText"));
      if (set_hint_func) {
        struct { RC::Unreal::FText InHintText; } hint_params{ RC::Unreal::FText(STR("PORT")) };
        m_port_input_widget->ProcessEvent(set_hint_func, &hint_params);
      }
      auto set_just_func = m_port_input_widget->GetFunctionByNameInChain(STR("SetJustification"));
      if (set_just_func) {
        struct { uint8_t InJustification; } just_params{ 1 }; // ETextJustify::Center
        m_port_input_widget->ProcessEvent(set_just_func, &just_params);
      }
    }
  }

  m_connect_button_widget = GetObjectProperty(m_mp_menu_widget, STR("yes"));
  m_back_button_widget = GetObjectProperty(m_mp_menu_widget, STR("no"));
  m_status_text_widget = GetObjectProperty(m_mp_menu_widget, STR("message"));

  if (m_connect_button_widget) {
    SetButtonLabel(m_connect_button_widget, STR("CONNECT"));
  }

  if (m_back_button_widget) {
    SetButtonLabel(m_back_button_widget, STR("BACK"));
  }

  if (m_status_text_widget) {
    auto set_text_func = m_status_text_widget->GetFunctionByNameInChain(STR("SetText"));
    if (set_text_func) {
      struct { RC::Unreal::FText InText; } text_params{ RC::Unreal::FText(STR("RUNWAY MULTIPLAYER")) };
      m_status_text_widget->ProcessEvent(set_text_func, &text_params);
    }

    auto apply_textbox_style = [&](RC::Unreal::UObject* tb, int32_t font_size) {
      if (!tb || !IsObjectValid(tb)) return;
      auto font_prop_src = m_status_text_widget->GetPropertyByNameInChain(STR("Font"));
      auto style_prop = tb->GetPropertyByNameInChain(STR("WidgetStyle"));
      if (style_prop) {
        auto style_base = reinterpret_cast<uint8_t*>(style_prop->ContainerPtrToValuePtr<void>(tb));
        if (style_base) {
          auto class_name = tb->GetClassPrivate()->GetName();
          if (class_name == STR("EditableTextBox")) {
            // Font at 0x0238
            if (font_prop_src) {
              auto src_ptr = font_prop_src->ContainerPtrToValuePtr<void>(m_status_text_widget);
              if (src_ptr) {
                font_prop_src->CopyCompleteValue(style_base + 0x0238, src_ptr);
                *reinterpret_cast<int32_t*>(style_base + 0x0238 + 0x0048) = font_size;
              }
            }

            // Foreground text color (In-Game Neon Cyan #A7F0FF) at 0x0290
            struct FLinearColor { float R, G, B, A; };
            *reinterpret_cast<FLinearColor*>(style_base + 0x0290) = { 0.384314f, 0.870588f, 1.0f, 1.0f };
            *reinterpret_cast<uint8_t*>(style_base + 0x0290 + 0x0010) = 0; // UseColor_Specified

            // Normal Background (Level Editor Dark Charcoal #3D3D3D) at 0x0028
            *reinterpret_cast<FLinearColor*>(style_base + 0x0028) = { 0.046875f, 0.046875f, 0.046875f, 0.85f };
            *reinterpret_cast<uint8_t*>(style_base + 0x0028 + 0x0010) = 0;

            // Hovered Background at 0x00B0
            *reinterpret_cast<FLinearColor*>(style_base + 0x00B0) = { 0.08f, 0.16f, 0.28f, 0.95f };
            *reinterpret_cast<uint8_t*>(style_base + 0x00B0 + 0x0010) = 0;

            // Focused Background at 0x0138
            *reinterpret_cast<FLinearColor*>(style_base + 0x0138) = { 0.04f, 0.20f, 0.35f, 1.0f };
            *reinterpret_cast<uint8_t*>(style_base + 0x0138 + 0x0010) = 0;

            // Internal Padding at 0x0228
            struct FMargin { float Left{20.0f}, Top{12.0f}, Right{20.0f}, Bottom{12.0f}; };
            *reinterpret_cast<FMargin*>(style_base + 0x0228) = { 20.0f, 12.0f, 20.0f, 12.0f };
          } else {
            // EditableText
            if (font_prop_src) {
              auto src_ptr = font_prop_src->ContainerPtrToValuePtr<void>(m_status_text_widget);
              if (src_ptr) {
                font_prop_src->CopyCompleteValue(style_base + 0x0008, src_ptr);
                *reinterpret_cast<int32_t*>(style_base + 0x0008 + 0x0048) = font_size;
              }
            }
            struct FLinearColor { float R, G, B, A; };
            *reinterpret_cast<FLinearColor*>(style_base + 0x0060) = { 0.384314f, 0.870588f, 1.0f, 1.0f };
            *reinterpret_cast<uint8_t*>(style_base + 0x0060 + 0x0010) = 0;
          }
        }
      }
    };

    apply_textbox_style(m_ip_input_widget, 52);
    apply_textbox_style(m_port_input_widget, 52);
  }

  // Create dedicated server status text block
  if (!m_server_status_text_widget || !IsObjectValid(m_server_status_text_widget)) {
    m_server_status_text_widget = spawn_internal_widget(STR("TextBlock"));
  }

  if (m_server_status_text_widget && IsObjectValid(m_server_status_text_widget)) {
    auto set_text_func = m_server_status_text_widget->GetFunctionByNameInChain(STR("SetText"));
    if (set_text_func) {
      std::wstring target_ip_w(m_server_ip.begin(), m_server_ip.end());
      std::wstring status_str = net_mgr.is_connected()
          ? (STR("STATUS: CONNECTED (") + target_ip_w + STR(":") + std::to_wstring(m_server_port) + STR(")"))
          : STR("STATUS: DISCONNECTED");
      struct { RC::Unreal::FText InText; } text_params{ RC::Unreal::FText(status_str.c_str()) };
      m_server_status_text_widget->ProcessEvent(set_text_func, &text_params);
    }
    if (m_status_text_widget) {
      auto font_prop_src = m_status_text_widget->GetPropertyByNameInChain(STR("Font"));
      auto font_prop_dst = m_server_status_text_widget->GetPropertyByNameInChain(STR("Font"));
      if (font_prop_src && font_prop_dst) {
        auto src_ptr = font_prop_src->ContainerPtrToValuePtr<void>(m_status_text_widget);
        auto dst_ptr = font_prop_dst->ContainerPtrToValuePtr<void>(m_server_status_text_widget);
        if (src_ptr && dst_ptr) {
          font_prop_dst->CopyCompleteValue(dst_ptr, src_ptr);
          *reinterpret_cast<int32_t*>(reinterpret_cast<uint8_t*>(dst_ptr) + 0x0048) = 38; // Font size 38
        }
      }
      auto col_prop_dst = m_server_status_text_widget->GetPropertyByNameInChain(STR("ColorAndOpacity"));
      if (col_prop_dst) {
        auto col_ptr = reinterpret_cast<uint8_t*>(col_prop_dst->ContainerPtrToValuePtr<void>(m_server_status_text_widget));
        if (col_ptr) {
          struct FLinearColor { float R, G, B, A; };
          *reinterpret_cast<FLinearColor*>(col_ptr) = { 0.2f, 0.95f, 0.55f, 1.0f }; // Soft Neon Mint
        }
      }
    }
    auto set_just_func = m_server_status_text_widget->GetFunctionByNameInChain(STR("SetJustification"));
    if (set_just_func) {
      struct { uint8_t InJustification; } just_params{ 1 }; // Center
      m_server_status_text_widget->ProcessEvent(set_just_func, &just_params);
    }
  }

  RC::Unreal::UObject* vert_box = nullptr;
  if (m_status_text_widget && IsObjectValid(m_status_text_widget)) {
    auto get_parent_func = m_status_text_widget->GetFunctionByNameInChain(STR("GetParent"));
    if (get_parent_func) {
      struct { RC::Unreal::UObject* ReturnValue{nullptr}; } p_params{};
      m_status_text_widget->ProcessEvent(get_parent_func, &p_params);
      vert_box = p_params.ReturnValue;
    }
  }

  if (!vert_box) {
    vert_box = GetObjectProperty(m_mp_menu_widget, STR("VerticalBox_241"));
  }

  // Retrieve button row (HorizontalBox_74) through the button's parent hierarchy
  RC::Unreal::UObject* btn_box = nullptr;
  if (m_connect_button_widget && IsObjectValid(m_connect_button_widget)) {
    auto get_p = m_connect_button_widget->GetFunctionByNameInChain(STR("GetParent"));
    if (get_p) {
      struct { RC::Unreal::UObject* ReturnValue{nullptr}; } p1{};
      m_connect_button_widget->ProcessEvent(get_p, &p1);
      if (p1.ReturnValue) {
        struct { RC::Unreal::UObject* ReturnValue{nullptr}; } p2{};
        p1.ReturnValue->ProcessEvent(get_p, &p2);
        btn_box = p2.ReturnValue;
      }
    }
  }

  // Create input row HorizontalBox containing IP and Port boxes
  auto input_row = spawn_internal_widget(STR("HorizontalBox"));
  if (input_row && m_ip_input_widget && m_port_input_widget) {
    auto add_child_h = input_row->GetFunctionByNameInChain(STR("AddChildToHorizontalBox"));
    if (!add_child_h) add_child_h = input_row->GetFunctionByNameInChain(STR("AddChild"));
    if (add_child_h) {
      // Add IP textbox (Weight 2.0)
      struct { RC::Unreal::UObject* Content; RC::Unreal::UObject* ReturnValue; } ip_p{ m_ip_input_widget, nullptr };
      input_row->ProcessEvent(add_child_h, &ip_p);
      if (ip_p.ReturnValue && IsObjectValid(ip_p.ReturnValue)) {
        auto set_size = ip_p.ReturnValue->GetFunctionByNameInChain(STR("SetSize"));
        if (set_size) {
          struct FSlateChildSize { float Value{2.0f}; uint8_t SizeRule{1}; };
          struct { FSlateChildSize InSize; } size_params{ {2.0f, 1} };
          ip_p.ReturnValue->ProcessEvent(set_size, &size_params);
        }
        auto set_pad = ip_p.ReturnValue->GetFunctionByNameInChain(STR("SetPadding"));
        if (set_pad) {
          struct FMargin { float Left{0.0f}, Top{0.0f}, Right{0.0f}, Bottom{0.0f}; };
          struct { FMargin InPadding; } pad_params{ {0.0f, 0.0f, 30.0f, 0.0f} };
          ip_p.ReturnValue->ProcessEvent(set_pad, &pad_params);
        }
      }

      // Add Port textbox (Weight 1.0)
      struct { RC::Unreal::UObject* Content; RC::Unreal::UObject* ReturnValue; } port_p{ m_port_input_widget, nullptr };
      input_row->ProcessEvent(add_child_h, &port_p);
      if (port_p.ReturnValue && IsObjectValid(port_p.ReturnValue)) {
        auto set_size = port_p.ReturnValue->GetFunctionByNameInChain(STR("SetSize"));
        if (set_size) {
          struct FSlateChildSize { float Value{1.0f}; uint8_t SizeRule{1}; };
          struct { FSlateChildSize InSize; } size_params{ {1.0f, 1} };
          port_p.ReturnValue->ProcessEvent(set_size, &size_params);
        }
      }
    }
  }

  if (vert_box && IsObjectValid(vert_box)) {
    RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-UI] Reconstructing VerticalBox container layout with buttons...\n"));

    // Clear existing children so Slate builds the exact 4-tier stack without overlap
    auto clear_func = vert_box->GetFunctionByNameInChain(STR("ClearChildren"));
    if (clear_func) {
      vert_box->ProcessEvent(clear_func, nullptr);
    }

    auto add_child_vb = [&](RC::Unreal::UObject* widget, float top_p, float bot_p, float left_p, float right_p, float fill_w) {
      if (!widget || !IsObjectValid(widget)) return;
      auto add_func = vert_box->GetFunctionByNameInChain(STR("AddChildToVerticalBox"));
      if (!add_func) add_func = vert_box->GetFunctionByNameInChain(STR("AddChild"));
      if (add_func) {
        struct { RC::Unreal::UObject* Content; RC::Unreal::UObject* ReturnValue; } params{ widget, nullptr };
        vert_box->ProcessEvent(add_func, &params);
        auto slot = params.ReturnValue;
        if (slot && IsObjectValid(slot)) {
          auto set_pad_func = slot->GetFunctionByNameInChain(STR("SetPadding"));
          if (set_pad_func) {
            struct FMargin { float Left{0.0f}, Top{0.0f}, Right{0.0f}, Bottom{0.0f}; };
            struct { FMargin InPadding; } pad_params{{left_p, top_p, right_p, bot_p}};
            slot->ProcessEvent(set_pad_func, &pad_params);
          }
          auto set_align_h_func = slot->GetFunctionByNameInChain(STR("SetHorizontalAlignment"));
          if (set_align_h_func) {
            struct { uint8_t InHorizontalAlignment; } align_params{ 2 }; // HAlign_Fill
            slot->ProcessEvent(set_align_h_func, &align_params);
          }
          auto set_align_v_func = slot->GetFunctionByNameInChain(STR("SetVerticalAlignment"));
          if (set_align_v_func) {
            struct { uint8_t InVerticalAlignment; } align_params{ 1 }; // VAlign_Center
            slot->ProcessEvent(set_align_v_func, &align_params);
          }
          auto set_size_func = slot->GetFunctionByNameInChain(STR("SetSize"));
          if (set_size_func) {
            struct FSlateChildSize { float Value{1.0f}; uint8_t SizeRule{1}; };
            struct { FSlateChildSize InSize; } size_params{ {fill_w, 1} };
            slot->ProcessEvent(set_size_func, &size_params);
          }
        }
      }
    };

    // 1. Header Title (Clear of the top frame bar)
    add_child_vb(m_status_text_widget, 70.0f, 5.0f, 0.0f, 0.0f, 1.0f);

    // 2. Dedicated Server Status Text
    add_child_vb(m_server_status_text_widget, 5.0f, 10.0f, 0.0f, 0.0f, 0.7f);

    // 3. IP + Port Input Row
    add_child_vb(input_row ? input_row : m_ip_input_widget, 10.0f, 15.0f, 250.0f, 250.0f, 1.2f);

    // 4. Back & Connect Button Row (80px bottom padding so buttons sit cleanly above the bottom frame bar)
    if (btn_box) {
      add_child_vb(btn_box, 15.0f, 80.0f, 0.0f, 0.0f, 1.0f);
    }
  }

  m_in_mp_menu = true;
  RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-UI] MP Menu widgets presented on confirmationPopupWidget_C!\n"));
}

auto MenuManager::close_mp_menu(RC::Unreal::UObject* main_menu_obj) -> void {
  m_in_mp_menu = false;
  auto remove_widget = [](RC::Unreal::UObject* widget) {
    if (widget && IsObjectValid(widget)) {
      auto remove_func = widget->GetFunctionByNameInChain(STR("RemoveFromParent"));
      if (remove_func) {
        widget->ProcessEvent(remove_func, nullptr);
      }
    }
  };

  if (m_mp_menu_widget && IsObjectValid(m_mp_menu_widget)) {
    remove_widget(m_mp_menu_widget);
  }

  if (main_menu_obj && IsObjectValid(main_menu_obj)) {
    auto set_vis_func = main_menu_obj->GetFunctionByNameInChain(STR("SetVisibility"));
    if (set_vis_func) {
      struct { uint8_t InVisibility; } vis_params{ 0 }; // ESlateVisibility::Visible
      main_menu_obj->ProcessEvent(set_vis_func, &vis_params);
    }
  }
}

auto MenuManager::update(NetworkManager& net_mgr) -> void {
  auto pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PlayerController"));
  if (pc && !pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) && IsObjectValid(pc)) {
    auto pc_name = pc->GetClassPrivate()->GetName();
    if (pc_name != STR("PC_MainMenu_C")) {
      // In gameplay level: do not search or touch main menu widgets
      m_runway_button = nullptr;
      m_injected_menu = nullptr;
      return;
    }
  }

  m_update_counter++;

  RC::Unreal::UObject* active_main_menu = nullptr;
  auto hud_obj = RC::Unreal::UObjectGlobals::FindFirstOf(STR("HUD_MainMenu_C"));
  if (hud_obj && !hud_obj->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject)) {
    auto active_menu_prop = hud_obj->GetPropertyByNameInChain(STR("activeMenuWidget"));
    if (active_menu_prop) {
      auto obj_prop = static_cast<RC::Unreal::FObjectProperty *>(active_menu_prop);
      if (obj_prop) {
        auto val_ptr = obj_prop->ContainerPtrToValuePtr<void>(hud_obj);
        if (val_ptr) {
          auto menu = obj_prop->GetObjectPropertyValue(val_ptr);
          if (menu && !menu->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) && IsObjectValid(menu)) {
            if (menu->GetClassPrivate()->GetName() == STR("mainMenuWidget_C")) {
              active_main_menu = menu;
            }
          }
        }
      }
    }
  }

  if (!active_main_menu) {
    active_main_menu = RC::Unreal::UObjectGlobals::FindFirstOf(STR("mainMenuWidget_C"));
  }

  if (m_update_counter % 15 == 0) {
    if (active_main_menu && !active_main_menu->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) && IsObjectValid(active_main_menu)) {
      inject_runway_button(active_main_menu);
    }
  }

  if (IsObjectValid(m_runway_button) && active_main_menu && IsObjectValid(active_main_menu)) {
    auto settings_btn = GetObjectProperty(active_main_menu, STR("settings"));
    if (!settings_btn) settings_btn = GetObjectProperty(active_main_menu, STR("exitGame"));
    if (settings_btn && IsObjectValid(settings_btn)) {
      auto get_op = settings_btn->GetFunctionByNameInChain(STR("GetRenderOpacity"));
      auto set_op = m_runway_button->GetFunctionByNameInChain(STR("SetRenderOpacity"));
      if (get_op && set_op) {
        struct { float ReturnValue{1.0f}; } op_r{};
        settings_btn->ProcessEvent(get_op, &op_r);
        struct { float InOpacity; } op_p{ op_r.ReturnValue };
        m_runway_button->ProcessEvent(set_op, &op_p);
      }
      auto get_vis = settings_btn->GetFunctionByNameInChain(STR("GetVisibility"));
      auto set_vis = m_runway_button->GetFunctionByNameInChain(STR("SetVisibility"));
      if (get_vis && set_vis) {
        struct { uint8_t ReturnValue{0}; } vis_r{};
        settings_btn->ProcessEvent(get_vis, &vis_r);
        struct { uint8_t InVisibility; } vis_p{ vis_r.ReturnValue };
        m_runway_button->ProcessEvent(set_vis, &vis_p);
      }
    }

    auto vert_box = GetObjectProperty(active_main_menu, STR("VerticalBox_158"));
    if (vert_box && IsObjectValid(vert_box)) {
      auto set_trans_func = vert_box->GetFunctionByNameInChain(STR("SetRenderTranslation"));
      if (set_trans_func) {
        struct FVector2D { float X{0.0f}; float Y{-25.0f}; };
        struct { FVector2D Translation; } trans_params{ {0.0f, -25.0f} };
        vert_box->ProcessEvent(set_trans_func, &trans_params);
      }
    }
  }

  if (IsObjectValid(m_runway_button)) {
    auto check_btn_hover = [](RC::Unreal::UObject *btn) -> bool {
      if (!btn || !IsObjectValid(btn)) return false;
      auto is_hovered_func = btn->GetFunctionByNameInChain(STR("IsHovered"));
      if (is_hovered_func) {
        struct { bool ReturnValue{false}; } hover_params{};
        btn->ProcessEvent(is_hovered_func, &hover_params);
        if (hover_params.ReturnValue) return true;
      }
      auto prop = btn->GetPropertyByNameInChain(STR("isHovered"));
      if (!prop) prop = btn->GetPropertyByNameInChain(STR("bIsHovered"));
      if (prop) {
        auto bool_prop = static_cast<RC::Unreal::FBoolProperty *>(prop);
        if (bool_prop) return bool_prop->GetPropertyValue(bool_prop->ContainerPtrToValuePtr<void>(btn));
      }
      return false;
    };

    static bool was_key_down = false;
    bool is_key_down = (GetAsyncKeyState(VK_LBUTTON) & 0x8000) != 0 ||
                       (GetAsyncKeyState(VK_RETURN) & 0x8000) != 0 ||
                       (GetAsyncKeyState(VK_SPACE) & 0x8000) != 0;

    if (!m_in_mp_menu) {
      if (check_btn_hover(m_runway_button) && is_key_down && !was_key_down) {
        if (active_main_menu) {
          open_mp_menu(active_main_menu, net_mgr);
        } else {
          RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-UI] Failed to find mainMenuWidget_C for open_mp_menu!\n"));
        }
      }
    } else {
      if (check_btn_hover(m_connect_button_widget) && is_key_down && !was_key_down) {
        std::string target_ip = m_server_ip;
        int target_port = m_server_port;

        if (m_ip_input_widget && IsObjectValid(m_ip_input_widget)) {
          auto get_text_func = m_ip_input_widget->GetFunctionByNameInChain(STR("GetText"));
          if (get_text_func) {
            struct { RC::Unreal::FText ReturnValue{}; } text_params{};
            m_ip_input_widget->ProcessEvent(get_text_func, &text_params);
            std::wstring ip_wstr = text_params.ReturnValue.ToString();
            if (!ip_wstr.empty()) {
              target_ip = std::string(ip_wstr.begin(), ip_wstr.end());
            }
          }
        }

        if (m_port_input_widget && IsObjectValid(m_port_input_widget)) {
          auto get_text_func = m_port_input_widget->GetFunctionByNameInChain(STR("GetText"));
          if (get_text_func) {
            struct { RC::Unreal::FText ReturnValue{}; } text_params{};
            m_port_input_widget->ProcessEvent(get_text_func, &text_params);
            std::wstring port_wstr = text_params.ReturnValue.ToString();
            if (!port_wstr.empty()) {
              try {
                target_port = std::stoi(port_wstr);
              } catch (...) {}
            }
          }
        }

        if (!net_mgr.is_connected()) {
          std::wstring target_ip_w(target_ip.begin(), target_ip.end());
          RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-UI] Connecting to {}:{}...\n"), target_ip_w.c_str(), target_port);
          net_mgr.initialize(target_ip, target_port);

          if (m_server_status_text_widget && IsObjectValid(m_server_status_text_widget)) {
            auto set_text_func = m_server_status_text_widget->GetFunctionByNameInChain(STR("SetText"));
            if (set_text_func) {
              std::wstring status_str = STR("STATUS: CONNECTED (") + target_ip_w + STR(":") + std::to_wstring(target_port) + STR(")");
              struct { RC::Unreal::FText InText; } text_params{ RC::Unreal::FText(status_str.c_str()) };
              m_server_status_text_widget->ProcessEvent(set_text_func, &text_params);
            }
          }
        }
      }

      if (check_btn_hover(m_back_button_widget) && is_key_down && !was_key_down) {
        RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-UI] Closing UMG Multiplayer Lobby Window...\n"));
        close_mp_menu(m_injected_main_menu);
      }
    }
    was_key_down = is_key_down;
  }
}
