with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'r', encoding='utf-8') as f:
    c = f.read()

# Find all "settings_key_export_pub" => "..." lines and add "settings_key_export_priv" after each
# We need to match lines like:         "settings_key_export_pub" => "Some text",
# and insert after them:         "settings_key_export_priv" => "Export .priv",

lines = c.split('\n')
new_lines = []
count = 0
for line in lines:
    new_lines.append(line)
    # Check if this line contains settings_key_export_pub in a translation (=>)
    if '"settings_key_export_pub"' in line and '=> "' in line:
        count += 1
        # Add the priv translation after this line with same indentation
        indent = line[: len(line) - len(line.lstrip())]
        new_lines.append(f'{indent}"settings_key_export_priv" => "Export .priv",')

print(f"Found {count} occurrences of settings_key_export_pub in translation sections")

with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'w', encoding='utf-8') as f:
    f.write('\n'.join(new_lines))
print("i18n translations updated")
