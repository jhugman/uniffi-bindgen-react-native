{%- macro initialization(init) %}
/**
 * This should be called before anything else.
 *
 * It is likely that this is being done for you by the library's `index.ts`.
 *
 * It checks versions of uniffi between when the Rust scaffolding was generated
 * and when the bindings were generated.
 *
 * It also initializes the machinery to enable Rust to talk back to Javascript.
 */
{%- if module.async_delivery %}
async function uniffiEnsureInitialized() {
    // Get the bindings contract version from our ComponentInterface
    const bindingsContractVersion = {{ init.bindings_contract_version }};
    // Get the scaffolding contract version by calling the into the dylib
    {%- if module.flavor.supports_globalthis_native_module() %}
    // A player that predates `asyncDelivery` ignores the flag and answers here,
    // on the JS thread, with the number itself. Every `await` below would still
    // pass, so this is the one place that can tell.
    const contractVersionCall: any = nativeModule().{{ init.ffi_contract_version_fn }}();
    if (typeof contractVersionCall?.then !== "function") {
        throw new UniffiInternalError.IncompatiblePlayer();
    }
    const scaffoldingContractVersion = await contractVersionCall;
    {%- else %}
    const scaffoldingContractVersion = await nativeModule().{{ init.ffi_contract_version_fn }}();
    {%- endif %}
    if (bindingsContractVersion !== scaffoldingContractVersion) {
        throw new UniffiInternalError.ContractVersionMismatch(scaffoldingContractVersion, bindingsContractVersion);
    }

    // Each call is a round trip to the player, so the checksums go out as one
    // burst, and the registrations as another once the checksums match.
    const checksums = await Promise.all([
        {%- for checksum in init.checksums %}
        nativeModule().{{ checksum.ffi_fn_name }}(),
        {%- endfor %}
    ]);
    const expected: [string, number][] = [
        {%- for checksum in init.checksums %}
        ["{{ checksum.raw_name }}", {{ checksum.expected_value }}],
        {%- endfor %}
    ];
    expected.forEach(([name, value], i) => {
        if (checksums[i] !== value) {
            throw new UniffiInternalError.ApiChecksumMismatch(name);
        }
    });

    await Promise.all([
        {%- for func in init.initialization_fns %}
        {{ func }}(),
        {%- endfor %}
    ]);
}
{%- else %}
function uniffiEnsureInitialized() {
    // Get the bindings contract version from our ComponentInterface
    const bindingsContractVersion = {{ init.bindings_contract_version }};
    // Get the scaffolding contract version by calling the into the dylib
    const scaffoldingContractVersion = nativeModule().{{ init.ffi_contract_version_fn }}();
    if (bindingsContractVersion !== scaffoldingContractVersion) {
        throw new UniffiInternalError.ContractVersionMismatch(scaffoldingContractVersion, bindingsContractVersion);
    }

    {%- for checksum in init.checksums %}
    if (nativeModule().{{ checksum.ffi_fn_name }}() !== {{ checksum.expected_value }}) {
        throw new UniffiInternalError.ApiChecksumMismatch("{{ checksum.raw_name }}");
    }
    {%- endfor %}

    {% for func in init.initialization_fns -%}
    {{ func }}();
    {% endfor -%}
}
{%- endif %}
{%- endmacro %}
