{%- macro simple_wrapper(wrapper) %}
// FfiConverter for {{ wrapper.type_label }}
{%- if wrapper.infra_class == "Box" %}
const {{ wrapper.ffi_converter_name }} = {{ wrapper.inner_converters[0] }};
{%- else if wrapper.infra_class == "Set" %}
const {{ wrapper.ffi_converter_name }} = new class extends AbstractFfiConverterByteArray<Set<{{ wrapper.type_label }}>> {
    private readonly items = new FfiConverterArray({{ wrapper.inner_converters[0] }});
    readFromCursor(c: UniffiCursor) { return new Set(this.items.readFromCursor(c)); }
    writeIntoCursor(value: Set<{{ wrapper.type_label }}>, c: UniffiCursor) { this.items.writeIntoCursor(Array.from(value), c); }
    allocationSize(value: Set<{{ wrapper.type_label }}>) { return this.items.allocationSize(Array.from(value)); }
}();
{%- else %}
const {{ wrapper.ffi_converter_name }} = new {{ wrapper.infra_class }}(
  {%- for conv in wrapper.inner_converters %}{{ conv }}{% if !loop.last %}, {% endif %}{%- endfor %});
{%- endif %}
{%- endmacro %}
