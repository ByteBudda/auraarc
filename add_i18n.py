with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'r', encoding='utf-8') as f:
    c = f.read()

# Insert "settings_key_export_priv" after "settings_key_export_pub" in all 18 languages
# We'll look for the pattern: "settings_key_export_pub" => "text", then insert after the comma

# Let's find all occurrences and insert
lines = c.split('\n')
new_lines = []
inserted = False

for line in lines:
    # Look for the pattern: "settings_key_export_pub" => "text",
    line = line.replace('"settings_key_export_pub"', '"settings_key_export_pub" => "')
    if '"settings_key_export_pub" => "' in line and not inserted:
        # Insert after this line
        new_line = line.rstrip() + ',\n        "settings_key_export_priv" => "Export .priv",'
        new_lines.append(new_line)
        new_lines.append(line)
        inserted = True
    else:
        new_lines.append(line)

if not inserted:
    print("No replacement needed")

with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'w', encoding='utf-8') as f:
    f.write('\n'.join(new_lines))
print("i18n file updated")
EOF