#include "pch.h"
#include "Undocumented.h"
#include "Tools.h"
#include "EnumNames.h"
#include "MFTools.h"
#include "FrameGenerator.h"

HRESULT FrameGenerator::EnsureRenderTarget(UINT width, UINT height)
{
	_width = width;
	_height = height;
	_prevTime = MFGetSystemTime();
	_frame = 0;
	return S_OK;
}

const bool FrameGenerator::HasD3DManager() const
{
	return _texture != nullptr;
}

HRESULT FrameGenerator::SetD3DManager(IUnknown* manager, UINT width, UINT height)
{
	RETURN_HR_IF_NULL(E_POINTER, manager);
	RETURN_HR_IF(E_INVALIDARG, !width || !height);

	RETURN_IF_FAILED(manager->QueryInterface(&_dxgiManager));
	RETURN_IF_FAILED(_dxgiManager->OpenDeviceHandle(&_deviceHandle));

	wil::com_ptr_nothrow<ID3D11Device> device;
	RETURN_IF_FAILED(_dxgiManager->GetVideoService(_deviceHandle, IID_PPV_ARGS(&device)));

	// create a texture/surface to write
	CD3D11_TEXTURE2D_DESC desc
	(
		DXGI_FORMAT_B8G8R8A8_UNORM,
		width,
		height,
		1,
		1,
		D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET
	);
	RETURN_IF_FAILED(device->CreateTexture2D(&desc, nullptr, &_texture));
	wil::com_ptr_nothrow<IDXGISurface> surface;
	RETURN_IF_FAILED(_texture.copy_to(&surface));

	// create a D2D1 render target from 2D GPU surface
	wil::com_ptr_nothrow<ID2D1Factory> d2d1Factory;
	RETURN_IF_FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, IID_PPV_ARGS(&d2d1Factory)));

	auto props = D2D1::RenderTargetProperties
	(
		D2D1_RENDER_TARGET_TYPE_DEFAULT,
		D2D1::PixelFormat(DXGI_FORMAT_UNKNOWN, D2D1_ALPHA_MODE_PREMULTIPLIED)
	);
	RETURN_IF_FAILED(d2d1Factory->CreateDxgiSurfaceRenderTarget(surface.get(), props, &_renderTarget));

	RETURN_IF_FAILED(CreateRenderTargetResources(width, height));

	// create GPU RGB => NV12 converter
	RETURN_IF_FAILED(CoCreateInstance(CLSID_VideoProcessorMFT, nullptr, CLSCTX_ALL, IID_PPV_ARGS(&_converter)));

	wil::com_ptr_nothrow<IMFAttributes> atts;
	RETURN_IF_FAILED(_converter->GetAttributes(&atts));
	TraceMFAttributes(atts.get(), L"VideoProcessorMFT");

	MFT_OUTPUT_STREAM_INFO info{};
	RETURN_IF_FAILED(_converter->GetOutputStreamInfo(0, &info));
	WINTRACE(L"FrameGenerator::SetD3DManager CLSID_VideoProcessorMFT flags:0x%08X size:%u alignment:%u", info.dwFlags, info.cbSize, info.cbAlignment);

	wil::com_ptr_nothrow<IMFMediaType> inputType;
	RETURN_IF_FAILED(MFCreateMediaType(&inputType));
	inputType->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
	inputType->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_RGB32);
	MFSetAttributeSize(inputType.get(), MF_MT_FRAME_SIZE, width, height);
	RETURN_IF_FAILED(_converter->SetInputType(0, inputType.get(), 0));

	wil::com_ptr_nothrow<IMFMediaType> outputType;
	RETURN_IF_FAILED(MFCreateMediaType(&outputType));
	outputType->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
	outputType->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12);
	MFSetAttributeSize(outputType.get(), MF_MT_FRAME_SIZE, width, height);
	RETURN_IF_FAILED(_converter->SetOutputType(0, outputType.get(), 0));

	// make sure the video processor works on GPU
	RETURN_IF_FAILED(_converter->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, (ULONG_PTR)manager));
	return S_OK;
}

// common to CPU & GPU
HRESULT FrameGenerator::CreateRenderTargetResources(UINT width, UINT height)
{
	assert(_renderTarget);
	RETURN_IF_FAILED(_renderTarget->CreateSolidColorBrush(D2D1::ColorF(1, 1, 1, 1), &_whiteBrush));

	RETURN_IF_FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown**)&_dwrite));
	RETURN_IF_FAILED(_dwrite->CreateTextFormat(L"Segoe UI", nullptr, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 40, L"", &_textFormat));
	RETURN_IF_FAILED(_textFormat->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER));
	RETURN_IF_FAILED(_textFormat->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER));
	_width = width;
	_height = height;
	return S_OK;
}

// Layout da memória (escrita pelo Lumicam):
//   0: uint32 magic 'CMG1' | 4: uint32 largura | 8: uint32 altura | 16: uint64 seq
//   64: NV12 (l*a*3/2) | depois: espaço do BGRA antigo (não usado: o RGB32 é feito aqui)
#define SHM_NAME L"Global\\LumicamFrames"
#define SHM_HEADER 64
#define SHM_MAGIC 0x31474D43

static const BYTE* ShmView(UINT w, UINT h)
{
	static HANDLE map = nullptr;
	static const BYTE* view = nullptr;
	if (!view)
	{
		// o app cria em Local\ (sem precisar de admin). Daqui (serviço FrameServer, sessão 0)
		// a sessão do usuário é alcançada por Session\<n>\; Global\ fica para versões antigas.
		map = OpenFileMappingW(FILE_MAP_READ, FALSE, L"Local\\LumicamFrames");
		if (!map) map = OpenFileMappingW(FILE_MAP_READ, FALSE, SHM_NAME);
		DWORD console = WTSGetActiveConsoleSessionId();
		for (DWORD s = 0; !map && s <= 16; s++)
		{
			DWORD id = s == 0 ? console : s;
			if (id == 0xFFFFFFFF || (s != 0 && id == console)) continue;
			wchar_t name[64];
			wsprintfW(name, L"Session\\%u\\LumicamFrames", id);
			map = OpenFileMappingW(FILE_MAP_READ, FALSE, name);
		}
		if (!map)
			return nullptr;
		view = (const BYTE*)MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
		if (!view)
		{
			CloseHandle(map);
			map = nullptr;
			return nullptr;
		}
	}
	auto hdr = (const UINT*)view;
	if (hdr[0] != SHM_MAGIC || hdr[1] != w || hdr[2] != h)
		return nullptr;
	return view;
}

HRESULT FrameGenerator::Generate(IMFSample* sample, REFGUID format, IMFSample** outSample)
{
	RETURN_HR_IF_NULL(E_POINTER, sample);
	RETURN_HR_IF_NULL(E_POINTER, outSample);
	*outSample = nullptr;

	wil::com_ptr_nothrow<IMFMediaBuffer> mediaBuffer;
	RETURN_IF_FAILED(sample->GetBufferByIndex(0, &mediaBuffer));
	wil::com_ptr_nothrow<IMF2DBuffer2> buffer2D;
	BYTE* scanline;
	LONG pitch;
	BYTE* start;
	DWORD length;
	RETURN_IF_FAILED(mediaBuffer->QueryInterface(IID_PPV_ARGS(&buffer2D)));
	RETURN_IF_FAILED(buffer2D->Lock2DSize(MF2DBuffer_LockFlags_Write, &scanline, &pitch, &start, &length));

	const UINT w = _width, h = _height;
	auto view = ShmView(w, h);
	// ritmo: espera um quadro novo da ponte por no máximo ~34 ms (medido no relógio, não em voltas:
	// Sleep(2) dura ~15,6 ms no Windows, e 17 voltas davam ~4 FPS com a imagem parada)
	if (view)
	{
		static ULONGLONG lastSeq = 0;
		auto seqPtr = (volatile const ULONGLONG*)(view + 16);
		const ULONGLONG limit = GetTickCount64() + 34;
		while (*seqPtr == lastSeq && GetTickCount64() < limit)
			Sleep(1);
		lastSeq = *seqPtr;
	}
	else
	{
		Sleep(33);
	}
	if (format == MFVideoFormat_NV12)
	{
		const BYTE* src = view ? view + SHM_HEADER : nullptr;
		for (UINT y = 0; y < h; y++)
		{
			if (src) CopyMemory(scanline + (LONG)y * pitch, src + (SIZE_T)y * w, w);
			else FillMemory(scanline + (LONG)y * pitch, w, 16);
		}
		BYTE* uvDst = scanline + (LONG)h * pitch;
		for (UINT y = 0; y < h / 2; y++)
		{
			if (src) CopyMemory(uvDst + (LONG)y * pitch, src + (SIZE_T)w * h + (SIZE_T)y * w, w);
			else FillMemory(uvDst + (LONG)y * pitch, w, 128);
		}
	}
	else
	{
		// RGB32: convertido aqui, do NV12, só quando algum app pede este formato (Zoom, Teams,
		// Discord e navegadores pedem NV12). O Lumicam não gasta CPU com BGRA à toa.
		const BYTE* yp = view ? view + SHM_HEADER : nullptr;
		const BYTE* uvp = yp ? yp + (SIZE_T)w * h : nullptr;
		for (UINT y = 0; y < h; y++)
		{
			UINT* row = (UINT*)(scanline + (LONG)y * pitch);
			if (!yp)
			{
				for (UINT x = 0; x < w; x++) row[x] = 0xFF000000;
				continue;
			}
			const BYTE* yr = yp + (SIZE_T)y * w;
			const BYTE* cr = uvp + (SIZE_T)(y / 2) * w;
			for (UINT x = 0; x < w; x += 2)
			{
				// BT.601 faixa limitada, igual ao resto do Lumicam
				int d = cr[x] - 128, e = cr[x + 1] - 128;
				int rv = 409 * e + 128, gv = -100 * d - 208 * e + 128, bv = 516 * d + 128;
				for (UINT k = 0; k < 2; k++)
				{
					int c = (yr[x + k] - 16) * 298;
					int r = (c + rv) >> 8, g = (c + gv) >> 8, bl = (c + bv) >> 8;
					r = r < 0 ? 0 : r > 255 ? 255 : r;
					g = g < 0 ? 0 : g > 255 ? 255 : g;
					bl = bl < 0 ? 0 : bl > 255 ? 255 : bl;
					row[x + k] = 0xFF000000u | ((UINT)r << 16) | ((UINT)g << 8) | (UINT)bl;
				}
			}
		}
	}
	buffer2D->Unlock2D();

	_frame++;
	sample->AddRef();
	*outSample = sample;
	return S_OK;
}
