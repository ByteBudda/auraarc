with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-ui\src\i18n.rs', 'r', encoding='utf-8') as f:
    c = f.read()
i = c.find('"settings_key_export_pub" =>')
while i != -1:
    print(repr(c[i:i+90]))
    i = c.find('"settings_key_export_pub" =>', i+1)
