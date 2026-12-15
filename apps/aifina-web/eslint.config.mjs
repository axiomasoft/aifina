import ts from 'typescript-eslint';
import vue from 'eslint-plugin-vue';
import parser from 'vue-eslint-parser';

export default [
  {files:['**/*.{ts,tsx,vue}'], languageOptions:{parser:ts.parser},
    plugins:{'@typescript-eslint':ts.plugin},
    rules:{
      '@typescript-eslint/no-explicit-any':'error',
      'no-restricted-syntax':['error',
        {selector:'Identifier[name="UTable"], ImportDeclaration[source.value=/\\/(U?Table)(\\.vue)?$/i]',message:'Use the v9 grid.'},
        {selector:':matches(TSPropertySignature,PropertyDefinition)[key.name=/minor|amount|money|price|gross|debit|credit|balance|total/i] TSNumberKeyword, Identifier[name=/minor|amount|money|price|gross|debit|credit|balance|total/i] > TSTypeAnnotation TSNumberKeyword',message:'Use WireMoney.'},
      ],
      'no-restricted-imports':['error',{patterns:['**/crates/**']}],
    }},
  {files:['**/*.vue'],languageOptions:{parser,parserOptions:{parser:ts.parser}},
    plugins:{vue},rules:{'vue/no-restricted-component-names':['error','UTable'],
      'vue/no-restricted-syntax':['error', {selector:'VElement[name=/^u-?table$/i]',message:'Use the v9 grid.'}]}},
];
