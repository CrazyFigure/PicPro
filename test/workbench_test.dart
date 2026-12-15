import "dart:typed_data";

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:picpro/src/app.dart';
import 'package:picpro/src/settings.dart';
import 'package:picpro/src/state/app_state.dart';
import 'package:picpro/src/ui/home_page.dart';
import 'package:picpro/src/ui/job_list.dart';
import 'package:picpro/src/ui/param_panel.dart';
import 'package:picpro/src/ui/preview_pane.dart';
import 'package:picpro/src/ui/widgets.dart';
import 'package:provider/provider.dart';

void main() {
  // 预览页签必须由操作决定，不能随布局重建跳回默认页。
  test('导入、取景、调色、关闭和重新开启规格', () async {
    final state = AppState();
    addTearDown(state.dispose);
    await state.addBytes('a.png', Uint8List(0));
    expect(state.view, PreviewView.original);
    expect(state.narrowTab, 1);
    state.cropModeChanged(CropMode.custom);
    state.setCustomSize(width: 300);
    state.commitCropBox();
    expect(state.view, PreviewView.preset);
    state.selectBackgroundColor(255, 0, 0);
    expect(state.settings.backgroundEnabled, isTrue);
    expect(state.view, PreviewView.effect);
    state.toggleCrop(false);
    expect(state.view, PreviewView.effect);
    state.toggleCrop(true);
    expect(state.settings.cropMode, CropMode.custom);
    expect(state.view, PreviewView.preset);
    await state.addBytes('b.png', Uint8List(0));
    expect(state.selectedJob?.name, 'b.png');
    expect(state.view, PreviewView.original);
  });

  Future<AppState> mount(WidgetTester tester, Size size) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = size;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final state = AppState();
    addTearDown(state.dispose);
    await tester.pumpWidget(
      ChangeNotifierProvider.value(
        value: state,
        child: MaterialApp(theme: buildAppTheme(), home: const HomePage()),
      ),
    );
    return state;
  }

  testWidgets('拖动只重新分配列表和预览宽度', (tester) async {
    await mount(tester, const Size(1280, 720));
    Rect rect(Type type) => tester.getRect(find.byType(type));
    final before = rect(JobList);
    final preview = rect(PreviewPane);
    final panel = rect(ParamPanel);
    await tester.dragFrom(before.centerRight + const Offset(6, 0), const Offset(90, 0));
    await tester.pump();
    final delta = rect(JobList).width - before.width;
    expect(delta, greaterThan(0));
    expect(rect(PreviewPane).width, closeTo(preview.width - delta, 0.01));
    expect(rect(ParamPanel), panel);
  });

  testWidgets('手机参数页与两个忙碌状态均可布局', (tester) async {
    final state = await mount(tester, const Size(320, 640));
    await tester.tap(find.text('参数'));
    await tester.pump();
    await tester.tap(find.byType(Switch).last);
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('标准'), findsOneWidget);
    expect(find.text('判定阈值'), findsNothing);
    for (final processing in [true, false]) {
      state.processing = processing;
      state.exporting = !processing;
      state.showTab(0);
      await tester.pump();
      expect(find.byType(BusyIndicator), findsOneWidget);
      expect(tester.widget<BusyFilledButton>(find.byType(BusyFilledButton)).onPressed, isNull);
    }
  });
}
