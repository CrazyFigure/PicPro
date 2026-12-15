{{flutter_js}}
{{flutter_build_config}}

// 固定使用随构建发布的引擎，避免移动网络访问外部 CDN 超时。
_flutter.loader.load({
  config: { canvasKitBaseUrl: new URL('canvaskit/', document.baseURI).href },
  serviceWorkerSettings: { serviceWorkerVersion: {{flutter_service_worker_version}} },
});
