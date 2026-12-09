import 'package:material_ui/material_ui.dart';
import 'package:two_dimensional_scrollables/two_dimensional_scrollables.dart';
import 'package:aifina_contracts/aifina_contracts.dart';
import 'ax_windowed_grid_source.dart';

class AxDataGrid extends StatefulWidget {
  const AxDataGrid({super.key, required this.fetch, required this.columns, this.initialFilters});
  final GridCall fetch;
  final List<Json> columns;
  final Json? initialFilters;
  @override
  State<AxDataGrid> createState() => _GridState();
}

class _GridState extends State<AxDataGrid> {
  late final source = AxWindowedGridSource(widget.fetch);
  final filters = <String,String>{};
  Future<Json?>? page;
  int index = 0;
  @override
  void initState() {
    super.initState();
    final initial = widget.initialFilters;
    if (initial != null) reset(initial);
  }
  void reset(Json filter) {
    source.reset(filter);
    index = 0;
    page = source.page(index);
  }
  void move(int i) => setState(() {index=i; page=source.page(i);});
  String? initial(String k) {
    if(k=='start'||k=='end') {
      final period=widget.initialFilters?['period'] as Json?;
      return period?[k] as String?;
    }
    return widget.initialFilters?[k] as String?;
  }
  String cell(Object? value) {
    if (value is! Json) return '';
    if (value['text'] case final String text) return text;
    final money=MoneyDto.fromJson(value);
    return '${money.minorString} ${money.currency}';
  }
  @override
  Widget build(BuildContext context) {
    return Column(children:[
      Wrap(children:[for(final k in ['accountId','bookCode','currency','start','end'])
        SizedBox(width:145,child:TextFormField(decoration:InputDecoration(labelText:k),
          initialValue: initial(k),
          onChanged:(v)=>filters[k]=v)),
        TextButton(onPressed:(){
          final initial=widget.initialFilters;
          setState(()=>reset({for(final k in ['accountId','bookCode','currency']) k:filters[k]??initial?[k]??'',
            'period':{for(final k in ['start','end']) k:filters[k]??(initial?['period'] as Json?)?[k]??''}}));
        },child:const Text('Apply filters'))]),
      FutureBuilder<Json?>(future:page,builder:(context,snapshot){
        if(snapshot.hasError) return TextButton(onPressed:()=>move(index),child:Text('Retry: ${snapshot.error}'));
        final window=snapshot.data;
        if(window==null || window['queryEpoch']!=source.epoch || snapshot.connectionState!=ConnectionState.done) return const SizedBox.shrink();
        final rows=(window['rows'] as List<Object?>).cast<Json>();
        final footer=(window['pinnedFooterRows'] as List<Object?>).cast<Json>();
        return Column(children:[SizedBox(height:240,child:TableView.builder(
          columnCount:widget.columns.length,rowCount:rows.length+footer.length+1,pinnedRowCount:1,
          trailingPinnedRowCount:footer.length,
          columnBuilder:(_)=>const TableSpan(extent:FixedTableSpanExtent(180)),
          rowBuilder:(_)=>const TableSpan(extent:FixedTableSpanExtent(32)),
          cellBuilder:(_,pos){
            final column=widget.columns[pos.column];
            final data=pos.row==0 ? column['title'] as String :
              cell((pos.row<=rows.length ? rows[pos.row-1]['cells'] as Json : footer[pos.row-1-rows.length])[column['key']]);
            return TableViewCell(child:Text(data));
          })),
          Row(children:[TextButton(onPressed:index>0?()=>move(index-1):null,child:const Text('Previous')),
            TextButton(onPressed:window['cursor']!=null?()=>move(index+1):null,child:const Text('Next'))])]);
      })]);
  }
}
