with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-app\src\state.rs', 'r', encoding='utf-8') as f:
    content = f.read()

# Find the broken block
start_marker = 'let notified = match generated {'
start_idx = content.find(start_marker)
if start_idx == -1:
    print("Start marker not found")
    exit(1)

# Find the end of this match block - look for the closing brace and the next line
# The structure is:
# let notified = match generated {
#     Ok((sk, pk)) => { ... }
#     Err(e) => ...
# };
# match notified { ... }

# Let's find the closing of the outer match
brace_count = 0
i = start_idx
found_first_brace = False
end_idx = -1
while i < len(content):
    if content[i] == '{':
        brace_count += 1
        found_first_brace = True
    elif content[i] == '}':
        brace_count -= 1
        if found_first_brace and brace_count == 0:
            end_idx = i + 1
            break
    i += 1

if end_idx == -1:
    print("Could not find end of match block")
    exit(1)

# Also include the semicolon and the next match notified block
# Find the next 'match notified'
next_match = content.find('match notified', end_idx)
if next_match != -1:
    # Find the end of that block too
    brace_count = 0
    i = next_match
    found_first_brace = False
    end_idx2 = -1
    while i < len(content):
        if content[i] == '{':
            brace_count += 1
            found_first_brace = True
        elif content[i] == '}':
            brace_count -= 1
            if found_first_brace and brace_count == 0:
                end_idx2 = i + 1
                break
        i += 1
    if end_idx2 != -1:
        end_idx = end_idx2

print(f"Found block from {start_idx} to {end_idx}")
print("=== OLD BLOCK ===")
print(content[start_idx:end_idx])

new_block = '''let notified = match generated {
                            Ok((sk, pk)) => {
                                let saved = auraarc_core::kem::save_pair_file(&file, &sk, &pk);
                                app_entity.update(app, |this, cx| match saved {
                                    Ok(()) => {
                                        this.kem_key = Some(sk.clone());
                                        this.kem_key_from =
                                            Some(file.to_string_lossy().to_string());
                                        this.settings.kem_keyfile =
                                            Some(file.to_string_lossy().to_string());
                                        // Раунд 58 (49): ключ попадает в контейнер + vault
                                        let vault_result =
                                            this.add_key_to_container(&file.to_string_lossy());
                                        let file_display = file.display().to_string();
                                        this.settings.save();
                                        cx.notify();
                                        // Формируем уведомление
                                        Some(match vault_result {
                                            Ok(()) => {
                                                crate::startup::log(
                                                    "ML-KEM: ключ добавлен в vault и сохранён на диск",
                                                );
                                                format!(
                                                    "Ключ ML-KEM создан: {}\nСохранён в защищённом хранилище. Plaintext-файл оставлен как резервная копия.",
                                                    file_display
                                                )
                                            }
                                            Err(e) => {
                                                crate::startup::log(&format!(
                                                    "ML-KEM: vault недоступен ({e}) — ключ только в plaintext-файле",
                                                ));
                                                format!(
                                                    "Ключ ML-KEM создан: {}\nХранилище заблокировано — ключ доступен только в этом сеансе. Разблокируйте хранилище, чтобы сохранить ключ навсегда.",
                                                    file_display
                                                )
                                            }
                                        })
                                    }
                                    Err(e) => {
                                        crate::startup::log(&format!(
                                            "ML-KEM: сохранение ключа: {e}"
                                        ));
                                        None
                                    }
                                })
                            }
                            Err(e) => Err(format!("Не удалось сгенерировать ключ: {e}")),
                        };
                        match notified {
                            Ok(msg) => window.push_notification(Notification::success(msg), app),
                            Err(e) => window.push_notification(Notification::error(e), app),
                        }'''

content = content[:start_idx] + new_block + content[end_idx:]

with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-app\src\state.rs', 'w', encoding='utf-8') as f:
    f.write(content)

print("Replaced successfully")