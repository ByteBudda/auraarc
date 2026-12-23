import re

with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'r', encoding='utf-8') as f:
    c = f.read()

# Pattern: find lines like:        "settings_key_export_pub" => "Some text",
# Insert after them:        "settings_key_export_priv" => "Export .priv",

lines = c.split('\n')
new_lines = []
count = 0
for line in lines:
    new_lines.append(line)
    if '"settings_key_export_pub"' in line and '=> "' in line:
        count += 1
        # Insert new line after this one
        new_lines.append('        "settings_key_export_priv" => "Export .priv",')

print(f"Found {count} occurrences of settings_key_export_pub")

with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'w', encoding='utf-8') as f:
    f.write('\n'.join(new_lines))
print("i18n updated")
