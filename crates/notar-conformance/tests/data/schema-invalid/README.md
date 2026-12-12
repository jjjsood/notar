# Schema-invalid documents

Each document is well-formed, matches an XRechnung 3.0 scenario of the KoSIT
configuration and breaks the schema of that scenario. The codes are those the
KoSIT validator reports; a test reads them from this table.

| file | break | expected codes |
|---|---|---|
| `ubl-invoice-order.xml` | `cbc:IssueDate` before `cbc:ID` | `cvc-complex-type.2.4.a` |
| `cii-order.xml` | `ram:TypeCode` before `ram:ID` | `cvc-complex-type.2.4.a` |
| `ubl-creditnote-unexpected-element.xml` | `cbc:InvoiceTypeCode` in a credit note | `cvc-complex-type.2.4.a` |
| `ubl-missing-child.xml` | no `cbc:PayableAmount` | `cvc-complex-type.2.4.b` |
| `ubl-undeclared-element.xml` | undeclared element under the strict wildcard of `ds:SignatureMethod` | `cvc-complex-type.2.4.c` |
| `cii-surplus-element.xml` | second `udt:Indicator` | `cvc-complex-type.2.4.d` |
| `ubl-element-in-simple-content.xml` | element inside `cbc:Name` | `cvc-complex-type.2.2` |
| `ubl-text-in-element-content.xml` | text inside `cac:LegalMonetaryTotal` | `cvc-complex-type.2.3` |
| `ubl-attribute-not-allowed.xml` | unknown attribute on `cbc:IssueDate` | `cvc-complex-type.3.2.2` |
| `ubl-missing-attribute.xml` | no `currencyID` on an amount | `cvc-complex-type.4` |
| `ubl-nil.xml` | `xsi:nil` on a non-nillable element | `cvc-elt.3.1` |
| `ubl-unknown-type.xml` | `xsi:type` naming no type | `cvc-elt.4.2` |
| `ubl-element-value.xml` | month 13 in `cbc:IssueDate`, a complex type with simple content | `cvc-datatype-valid.1.2.1`, `cvc-complex-type.2.2` |
| `cii-element-value.xml` | `no` in `udt:Indicator`, a built-in simple type | `cvc-datatype-valid.1.2.1`, `cvc-type.3.1.3` |
| `ubl-attribute-value.xml` | `languageID` that is no language tag | `cvc-pattern-valid`, `cvc-attribute.3` |
| `cii-fixed-value.xml` | `listAgencyID` other than the fixed `6` | `cvc-complex-type.3.1` |
| `ubl-enumeration.xml` | XAdES `Qualifier` outside its enumeration | `cvc-enumeration-valid`, `cvc-attribute.3` |
| `ubl-duplicate-id.xml` | the same `Id` on two signature elements | `cvc-id.2`, `cvc-attribute.3` |
| `ubl-several-breaks.xml` | five breaks: date value, unknown attribute, stray text, missing `currencyID`, unknown element | `cvc-datatype-valid.1.2.1`, `cvc-complex-type.2.2`, `cvc-complex-type.3.2.2`, `cvc-complex-type.2.3`, `cvc-complex-type.4`, `cvc-complex-type.2.4.a` |
| `ubl-any-uri.xml` | no `currencyID`, and one doubtful `xs:anyURI` value per line: `%G1`, `a#b#c`, `http://[x`, `a` DEL `b` (accepted), `1a:b` | `cvc-complex-type.4`, `cvc-datatype-valid.1.2.1`, `cvc-attribute.3` |
